// Screen capture + hardware H.264 encode for the macOS host. Spawned by the Rust server.
//
// Usage: capture [maxWidth=1280] [fps=60] [bitrateMbps=20]
//   1280 is deliberate: on an M1 Pro (with the companion below running), H.264 encode takes ~6 ms
//   up to ~1 megapixel (1280x800) and 7.3-9 ms above it, whatever the encoder settings (measured).
// stdout, one record per encoded frame (little-endian):
//   u32 len (bytes after this field) | u8 flags | u16 width | u16 height
//   | u64 t_capture_ns | u64 t_delivered_ns | u64 t_encoded_ns | [u32 ltr_token if bit1] | Annex-B access unit
//   flags: bit0 keyframe, bit1 LTR token follows (ack it once decoded), bit2 LTR refresh (decodable after loss)
//   bit3 audio: width = channels, height = sample rate, t_capture = first sample, payload = PCM s16le interleaved
//   All times are CLOCK_UPTIME_RAW nanoseconds, the clock Rust's Instant uses on macOS.
// stdin: 'k' = encode a keyframe next (resends the last frame at once if the screen is idle);
//   'b' + u32 LE kbps = new target bitrate (the phone's rate controller);
//   'a' + u32 LE token = the phone decoded the frame with that LTR token;
//   'r' = recover: next frame references only acknowledged frames (a keyframe if none is acknowledged).
// Needs Screen Recording permission for the app that launched it (your terminal).

import CoreMedia
import Foundation
import ScreenCaptureKit
import VideoToolbox

let args = CommandLine.arguments
let maxWidth = args.count > 1 ? Int(args[1]) ?? 1280 : 1280
let fps = args.count > 2 ? Int32(args[2]) ?? 60 : 60
let bitrate = (args.count > 3 ? Int(args[3]) ?? 20 : 20) * 1_000_000

func nowNs() -> UInt64 { clock_gettime_nsec_np(CLOCK_UPTIME_RAW) }
func log(_ s: String) { FileHandle.standardError.write(("capture: " + s + "\n").data(using: .utf8)!) }
func le<T: FixedWidthInteger>(_ v: T) -> Data { withUnsafeBytes(of: v.littleEndian) { Data($0) } }

let startCode: [UInt8] = [0, 0, 0, 1]

let outLock = NSLock()

/// AVCC (length-prefixed) sample -> Annex-B, with SPS/PPS in front of keyframes so the
/// decoder can (re)start from any keyframe.
func annexB(_ sb: CMSampleBuffer) -> (Data, Bool)? {
    guard let bb = CMSampleBufferGetDataBuffer(sb) else { return nil }
    let atts = CMSampleBufferGetSampleAttachmentsArray(sb, createIfNecessary: false) as? [[CFString: Any]]
    let key = !((atts?.first?[kCMSampleAttachmentKey_NotSync] as? Bool) ?? false)
    var out = Data()
    if key, let fd = CMSampleBufferGetFormatDescription(sb) {
        var count = 0
        CMVideoFormatDescriptionGetH264ParameterSetAtIndex(fd, parameterSetIndex: 0, parameterSetPointerOut: nil,
            parameterSetSizeOut: nil, parameterSetCountOut: &count, nalUnitHeaderLengthOut: nil)
        for i in 0..<count {
            var p: UnsafePointer<UInt8>?
            var n = 0
            CMVideoFormatDescriptionGetH264ParameterSetAtIndex(fd, parameterSetIndex: i, parameterSetPointerOut: &p,
                parameterSetSizeOut: &n, parameterSetCountOut: nil, nalUnitHeaderLengthOut: nil)
            if let p { out.append(contentsOf: startCode); out.append(p, count: n) }
        }
    }
    let len = CMBlockBufferGetDataLength(bb)
    var avcc = [UInt8](repeating: 0, count: len)
    CMBlockBufferCopyDataBytes(bb, atOffset: 0, dataLength: len, destination: &avcc)
    var i = 0
    while i + 4 <= len {
        let n = Int(avcc[i]) << 24 | Int(avcc[i + 1]) << 16 | Int(avcc[i + 2]) << 8 | Int(avcc[i + 3])
        guard i + 4 + n <= len else { break }
        out.append(contentsOf: startCode)
        out.append(contentsOf: avcc[(i + 4)..<(i + 4 + n)])
        i += 4 + n
    }
    return (out, key)
}

final class Encoder {
    let session: VTCompressionSession
    let width: Int32, height: Int32
    let emit: Bool

    init(width: Int32, height: Int32, emit: Bool = true) {
        self.width = width
        self.height = height
        self.emit = emit
        // Low-latency rate control: no frame queue inside the encoder, every frame out ASAP.
        let spec = [kVTVideoEncoderSpecification_EnableLowLatencyRateControl: kCFBooleanTrue] as CFDictionary
        var s: VTCompressionSession?
        let st = VTCompressionSessionCreate(allocator: nil, width: width, height: height,
            codecType: kCMVideoCodecType_H264, encoderSpecification: spec, imageBufferAttributes: nil,
            compressedDataAllocator: nil, outputCallback: nil, refcon: nil, compressionSessionOut: &s)
        guard st == noErr, let s else { log("VTCompressionSessionCreate failed: \(st)"); exit(1) }
        func set(_ k: CFString, _ v: CFTypeRef) {
            let r = VTSessionSetProperty(s, key: k, value: v)
            if r != noErr { log("encoder property \(k) not applied (\(r))") }
        }
        set(kVTCompressionPropertyKey_RealTime, kCFBooleanTrue)
        set(kVTCompressionPropertyKey_AllowFrameReordering, kCFBooleanFalse) // no B-frames
        set(kVTCompressionPropertyKey_ProfileLevel, kVTProfileLevel_H264_ConstrainedHigh_AutoLevel)
        set(kVTCompressionPropertyKey_AverageBitRate, bitrate as CFNumber)
        set(kVTCompressionPropertyKey_ExpectedFrameRate, fps as CFNumber)
        set(kVTCompressionPropertyKey_MaxKeyFrameInterval, 1_000_000 as CFNumber) // keyframes only on request
        set(kVTCompressionPropertyKey_MaximizePowerEfficiency, kCFBooleanFalse)
        // Long-term references: every frame gets a token; frames the phone acknowledges can serve as a reference
        // for a recovery frame (ForceLTRRefresh) after loss, about the size of a P frame instead of a keyframe.
        set(kVTCompressionPropertyKey_EnableLTR, kCFBooleanTrue)
        VTCompressionSessionPrepareToEncodeFrames(s)
        session = s
    }

    func encode(_ pb: CVPixelBuffer, pts: CMTime, tCapture: UInt64, tDelivered: UInt64, key: Bool,
                refresh: Bool = false, acks: [Int] = [], done: @escaping () -> Void = {}) {
        var opts: [CFString: Any] = [:]
        if key { opts[kVTEncodeFrameOptionKey_ForceKeyFrame] = kCFBooleanTrue }
        if refresh { opts[kVTEncodeFrameOptionKey_ForceLTRRefresh] = kCFBooleanTrue }
        if !acks.isEmpty { opts[kVTEncodeFrameOptionKey_AcknowledgedLTRTokens] = acks as CFArray }
        let props = opts.isEmpty ? nil : opts as CFDictionary
        let (w, h) = (UInt16(width), UInt16(height))
        let st = VTCompressionSessionEncodeFrame(session, imageBuffer: pb, presentationTimeStamp: pts, duration: .invalid,
            frameProperties: props, infoFlagsOut: nil) { status, _, sb in
            let tEncoded = nowNs()
            defer { done() }
            guard self.emit, status == noErr, let sb, let (payload, isKey) = annexB(sb) else { return }
            let atts = CMSampleBufferGetSampleAttachmentsArray(sb, createIfNecessary: false) as? [[CFString: Any]]
            let token = (atts?.first?[kVTSampleAttachmentKey_RequireLTRAcknowledgementToken] as? Int).map(UInt32.init)
            var rec = Data(capacity: payload.count + 37)
            rec.append(le(UInt32(29 + (token == nil ? 0 : 4) + payload.count)))
            rec.append((isKey ? 1 : 0) | (token == nil ? 0 : 2) | (refresh && !isKey ? 4 : 0))
            rec.append(le(w)); rec.append(le(h))
            rec.append(le(tCapture)); rec.append(le(tDelivered)); rec.append(le(tEncoded))
            if let token { rec.append(le(token)) }
            rec.append(payload)
            outLock.lock()
            FileHandle.standardOutput.write(rec)
            outLock.unlock()
        }
        if st != noErr { log("encode failed: \(st)"); done() } // no callback will come
    }
}

/// Companion: measured on an M1 Pro, a lone H.264 session takes ~12 ms per 1280x830 frame (p99 ~17),
/// but ~7 ms (p99 ~12) while *another process* runs a same-size session whose timestamps claim 60 fps,
/// even if it really encodes one frame every 2 s. The driver seems to set the encoder's performance
/// level from the declared stream rate; our real ~30 fps stream alone leaves it low.
/// Didn't work: a second session in the same process, a blank or repeated frame, 1 s timestamps,
/// a small (320x200) session. A real 60 fps companion contends and makes things worse.
/// So we relaunch ourselves as `capture --companion W H`. It exits when we do (its stdin closes).
/// GR_NO_COMPANION=1 turns it off, for A/B.
var companionProcess: Process?
func startCompanion(width w: Int, height h: Int) {
    guard ProcessInfo.processInfo.environment["GR_NO_COMPANION"] != "1" else { return }
    let p = Process()
    p.executableURL = URL(fileURLWithPath: CommandLine.arguments[0])
    p.arguments = ["--companion", "\(w)", "\(h)"]
    p.standardInput = Pipe() // we keep the write end; when we die it closes and the companion exits
    p.standardOutput = FileHandle.nullDevice
    do { try p.run(); companionProcess = p } catch { log("companion not started: \(error)") }
}

func runCompanion(width w: Int, height h: Int) -> Never {
    let enc = Encoder(width: Int32(w), height: Int32(h), emit: false)
    // Two different busy frames, alternated: re-encoding one identical frame doesn't have the effect,
    // and neither does a blank one (measured).
    let frames: [CVPixelBuffer] = (0..<2).compactMap { seed in
        var pb: CVPixelBuffer?
        CVPixelBufferCreate(nil, w, h, kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
            [kCVPixelBufferIOSurfacePropertiesKey: [:]] as CFDictionary, &pb)
        guard let pb else { return nil }
        CVPixelBufferLockBaseAddress(pb, [])
        for plane in 0..<2 {
            let base = CVPixelBufferGetBaseAddressOfPlane(pb, plane)!.assumingMemoryBound(to: UInt8.self)
            let len = CVPixelBufferGetBytesPerRowOfPlane(pb, plane) * CVPixelBufferGetHeightOfPlane(pb, plane)
            for k in 0..<len { base[k] = UInt8(truncatingIfNeeded: ((k &+ seed &* 7919) &* 2654435761) >> 13) }
        }
        CVPixelBufferUnlockBaseAddress(pb, [])
        return pb
    }
    Thread { var b: UInt8 = 0; while read(0, &b, 1) == 1 {}; exit(0) }.start()
    var n: Int64 = 0
    while true {
        if !frames.isEmpty {
            VTCompressionSessionEncodeFrame(enc.session, imageBuffer: frames[Int(n) % frames.count],
                presentationTimeStamp: CMTime(value: n, timescale: 60), duration: .invalid,
                frameProperties: nil, infoFlagsOut: nil) { _, _, _ in }
        }
        n += 1
        sleep(2)
    }
}

final class Capture: NSObject, SCStreamOutput, SCStreamDelegate {
    let queue = DispatchQueue(label: "capture", qos: .userInteractive)
    let audioQueue = DispatchQueue(label: "audio", qos: .userInteractive)
    var audioFrames = 0, lastAudioLog: UInt64 = 0, warnedAudio = false
    var stream: SCStream?
    var encoder: Encoder?
    // Touched only on `queue`.
    var wantKey = true
    var wantRefresh = false
    var acks: [Int] = []       // acknowledged since the last encode, handed to the next one
    var ackedSinceKey = false  // a refresh needs an acknowledged frame newer than the last keyframe
    var keyToken = 0           // tokens count frames; acks below this predate the last keyframe
    var nextToken = 0
    var last: CVPixelBuffer?
    // Backlog guard: at most one frame inside the encoder. A frame that arrives while it is busy waits
    // here, and a newer one replaces it, so a slow encode costs one frame of delay, never a growing queue.
    var busy = false
    var pending: (pb: CVPixelBuffer, pts: CMTime, tCapture: UInt64, tDelivered: UInt64)?
    var coalesced = 0, lastCoalesceLog: UInt64 = 0

    func start() async throws {
        let content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true)
        guard let display = content.displays.first else { log("no display"); exit(1) }
        // display.width is in points; Retina gives 2x pixels. Cap at maxWidth, keep aspect, even sizes.
        let w = min(maxWidth, display.width * 2) & ~1
        let h = (w * display.height / display.width) & ~1
        let cfg = SCStreamConfiguration()
        cfg.width = w
        cfg.height = h
        cfg.minimumFrameInterval = CMTime(value: 1, timescale: fps)
        cfg.queueDepth = 3 // fewest buffers SCK allows without stalling
        cfg.pixelFormat = kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange // encoder-native, no conversion
        cfg.showsCursor = true
        // System audio, uncompressed (~1.5 Mbps, nothing next to the video; no codec delay). Preferred: a Core Audio
        // process tap (2.7 ms buffers as the mixer renders). SCK audio comes in 20 ms buffers up to ~17 ms late, which
        // the phone has to buffer away; it is the fallback (and GR_AUDIO=sck, for A/B).
        let tap = ProcessInfo.processInfo.environment["GR_AUDIO"] != "sck" && startAudioTap()
        cfg.capturesAudio = !tap
        cfg.sampleRate = 48000
        cfg.channelCount = 2
        cfg.excludesCurrentProcessAudio = true
        encoder = Encoder(width: Int32(w), height: Int32(h))
        startCompanion(width: w, height: h)
        let s = SCStream(filter: SCContentFilter(display: display, excludingWindows: []), configuration: cfg, delegate: self)
        try s.addStreamOutput(self, type: .screen, sampleHandlerQueue: queue)
        if !tap { try s.addStreamOutput(self, type: .audio, sampleHandlerQueue: audioQueue) }
        try await s.startCapture()
        stream = s
        log("capturing display \(display.displayID) at \(w)x\(h) \(fps) fps \(bitrate / 1_000_000) Mbps")
    }

    func stream(_ stream: SCStream, didOutputSampleBuffer sb: CMSampleBuffer, of type: SCStreamOutputType) {
        let tDelivered = nowNs()
        if type == .audio { emitAudio(sb, tDelivered); return }
        guard type == .screen, let pb = CMSampleBufferGetImageBuffer(sb) else { return }
        if let atts = CMSampleBufferGetSampleAttachmentsArray(sb, createIfNecessary: false) as? [[SCStreamFrameInfo: Any]],
           let raw = atts.first?[.status] as? Int, SCFrameStatus(rawValue: raw) != .complete { return }
        let pts = CMSampleBufferGetPresentationTimeStamp(sb) // host clock = CLOCK_UPTIME_RAW
        last = pb
        submit((pb, pts, UInt64(CMTimeGetSeconds(pts) * 1e9), tDelivered))
    }

    /// On `queue`.
    private func submit(_ f: (pb: CVPixelBuffer, pts: CMTime, tCapture: UInt64, tDelivered: UInt64)) {
        guard !busy else {
            if pending != nil { coalesced += 1 }
            pending = f
            return
        }
        guard let encoder else { return }
        busy = true
        let key = wantKey || (wantRefresh && !ackedSinceKey)
        let refresh = wantRefresh && !key
        if key { ackedSinceKey = false; keyToken = nextToken }
        nextToken += 1 // ponytail: assumes VT numbers frames 0,1,2... (measured); if not, read the token back instead
        let acks = self.acks
        self.acks = []
        encoder.encode(f.pb, pts: f.pts, tCapture: f.tCapture, tDelivered: f.tDelivered, key: key, refresh: refresh, acks: acks) {
            self.queue.async {
                self.busy = false
                if let p = self.pending { self.pending = nil; self.submit(p) }
                let now = nowNs()
                if self.coalesced > 0, now - self.lastCoalesceLog > 1_000_000_000 {
                    log("encoder busy: dropped \(self.coalesced) stale frame(s)")
                    self.coalesced = 0
                    self.lastCoalesceLog = now
                }
            }
        }
        wantKey = false
        wantRefresh = false
    }

    func ack(_ token: Int) {
        queue.async {
            self.acks.append(token)
            if token >= self.keyToken { self.ackedSinceKey = true }
        }
    }

    /// SCK audio: Float32, one buffer per channel. On `audioQueue`.
    private func emitAudio(_ sb: CMSampleBuffer, _ tDelivered: UInt64) {
        guard let fd = CMSampleBufferGetFormatDescription(sb),
              let asbd = CMAudioFormatDescriptionGetStreamBasicDescription(fd)?.pointee else { return }
        let tCapture = UInt64(CMTimeGetSeconds(CMSampleBufferGetPresentationTimeStamp(sb)) * 1e9)
        do {
            try sb.withAudioBufferList { bufs, _ in
                emitPCM(bufs, asbd, CMSampleBufferGetNumSamples(sb), tCapture, tDelivered)
            }
        } catch {
            if !warnedAudio { warnedAudio = true; log("audio: no buffer list: \(error)") }
        }
    }

    /// Float32 (interleaved or one buffer per channel) -> s16 interleaved audio record on stdout.
    private func emitPCM(_ bufs: UnsafeMutableAudioBufferListPointer, _ asbd: AudioStreamBasicDescription, _ n: Int,
                         _ tCapture: UInt64, _ tDelivered: UInt64) {
        guard asbd.mFormatID == kAudioFormatLinearPCM, asbd.mFormatFlags & kAudioFormatFlagIsFloat != 0, n > 0 else {
            if !warnedAudio { warnedAudio = true; log("audio: unexpected format \(asbd)") }
            return
        }
        let ch = min(2, Int(asbd.mChannelsPerFrame))
        let stride = Int(asbd.mChannelsPerFrame)
        let interleaved = asbd.mFormatFlags & kAudioFormatFlagIsNonInterleaved == 0
        var pcm = Data(count: n * ch * 2)
        pcm.withUnsafeMutableBytes { raw in
            let out = raw.bindMemory(to: Int16.self)
            for c in 0..<ch {
                guard let d = (interleaved ? bufs[0] : bufs[c]).mData else { return }
                let src = d.assumingMemoryBound(to: Float32.self)
                for i in 0..<n {
                    let v = interleaved ? src[i * stride + c] : src[i]
                    out[i * ch + c] = Int16(max(-1, min(1, v)) * 32767).littleEndian
                }
            }
        }
        var rec = Data(capacity: pcm.count + 33)
        rec.append(le(UInt32(29 + pcm.count)))
        rec.append(8)
        rec.append(le(UInt16(ch))); rec.append(le(UInt16(asbd.mSampleRate)))
        rec.append(le(tCapture)); rec.append(le(tDelivered)); rec.append(le(nowNs()))
        rec.append(pcm)
        outLock.lock()
        FileHandle.standardOutput.write(rec)
        outLock.unlock()
        audioFrames += n
        if tDelivered - lastAudioLog > 10_000_000_000 {
            if lastAudioLog != 0 { log("audio: \(n) frames per buffer, \(audioFrames / 10) frames/s") }
            audioFrames = 0
            lastAudioLog = tDelivered
        }
    }

    /// Core Audio process tap (macOS 14.2+) on everything the Mac plays, read through a private aggregate device with
    /// 128-frame IO buffers. Needs "System Audio Recording" permission for the terminal (silence without it).
    private func startAudioTap() -> Bool {
        func fail(_ what: String, _ st: OSStatus) -> Bool { log("audio tap: \(what) failed (\(st)), using SCK audio"); return false }
        func prop<T>(_ obj: AudioObjectID, _ sel: AudioObjectPropertySelector, _ v: inout T) -> OSStatus {
            var addr = AudioObjectPropertyAddress(mSelector: sel, mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain)
            var size = UInt32(MemoryLayout<T>.size)
            return AudioObjectGetPropertyData(obj, &addr, 0, nil, &size, &v)
        }
        let desc = CATapDescription(stereoGlobalTapButExcludeProcesses: [])
        desc.isPrivate = true
        desc.muteBehavior = .unmuted
        var tap = AudioObjectID(kAudioObjectUnknown)
        var st = AudioHardwareCreateProcessTap(desc, &tap)
        guard st == noErr else { return fail("create tap", st) }
        var fmt = AudioStreamBasicDescription()
        st = prop(tap, kAudioTapPropertyFormat, &fmt)
        guard st == noErr else { return fail("tap format", st) }
        guard fmt.mSampleRate == 48000 else { log("audio tap: \(fmt.mSampleRate) Hz, phone wants 48000; using SCK audio"); return false }
        // The aggregate is clocked by the default output device; drift compensation keeps the tap in step.
        var out = AudioObjectID(kAudioObjectUnknown)
        var outUID: CFString = "" as CFString
        guard prop(AudioObjectID(kAudioObjectSystemObject), kAudioHardwarePropertyDefaultSystemOutputDevice, &out) == noErr,
              prop(out, kAudioDevicePropertyDeviceUID, &outUID) == noErr else { return fail("output device", -1) }
        let agg: [String: Any] = [
            kAudioAggregateDeviceNameKey: "gameremote tap",
            kAudioAggregateDeviceUIDKey: UUID().uuidString,
            kAudioAggregateDeviceIsPrivateKey: true,
            kAudioAggregateDeviceMainSubDeviceKey: outUID as String,
            kAudioAggregateDeviceSubDeviceListKey: [[kAudioSubDeviceUIDKey: outUID as String]],
            kAudioAggregateDeviceTapListKey: [[kAudioSubTapUIDKey: desc.uuid.uuidString, kAudioSubTapDriftCompensationKey: true]],
            kAudioAggregateDeviceTapAutoStartKey: true,
        ]
        var dev = AudioObjectID(kAudioObjectUnknown)
        st = AudioHardwareCreateAggregateDevice(agg as CFDictionary, &dev)
        guard st == noErr else { return fail("aggregate device", st) }
        var frames: UInt32 = 128
        var addr = AudioObjectPropertyAddress(mSelector: kAudioDevicePropertyBufferFrameSize, mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain)
        st = AudioObjectSetPropertyData(dev, &addr, 0, nil, UInt32(MemoryLayout<UInt32>.size), &frames)
        if st != noErr { log("audio tap: 128-frame buffer not applied (\(st))") }
        var tb = mach_timebase_info_data_t()
        mach_timebase_info(&tb)
        var proc: AudioDeviceIOProcID?
        st = AudioDeviceCreateIOProcIDWithBlock(&proc, dev, audioQueue) { [self] _, input, inTime, _, _ in
            let tDelivered = nowNs()
            let bufs = UnsafeMutableAudioBufferListPointer(UnsafeMutablePointer(mutating: input))
            guard bufs.count > 0 else { return }
            let bytesPerFrame = fmt.mFormatFlags & kAudioFormatFlagIsNonInterleaved == 0 ? Int(fmt.mBytesPerFrame) : 4
            let n = Int(bufs[0].mDataByteSize) / max(1, bytesPerFrame)
            // Host time of the first sample, mach ticks -> ns (= CLOCK_UPTIME_RAW, the video clock)
            let t = inTime.pointee.mFlags.contains(.hostTimeValid) ? inTime.pointee.mHostTime * UInt64(tb.numer) / UInt64(tb.denom) : tDelivered
            emitPCM(bufs, fmt, n, t, tDelivered)
        }
        guard st == noErr, let proc else { return fail("IO proc", st) }
        st = AudioDeviceStart(dev, proc)
        guard st == noErr else { return fail("start", st) }
        log("audio tap: system audio \(Int(fmt.mSampleRate)) Hz \(fmt.mChannelsPerFrame) ch, \(frames)-frame buffers")
        return true
    }

    func setBitrate(_ bps: Int) {
        queue.async {
            guard let e = self.encoder else { return }
            VTSessionSetProperty(e.session, key: kVTCompressionPropertyKey_AverageBitRate, value: bps as CFNumber)
        }
    }

    /// SCK sends no frames while the screen is static, so a keyframe request re-encodes the last frame now.
    func requestKey(refresh: Bool = false) {
        queue.async {
            if refresh { self.wantRefresh = true } else { self.wantKey = true }
            guard let pb = self.last, self.pending == nil else { return } // a pending frame will carry the key
            let t = nowNs()
            self.submit((pb, CMTime(value: CMTimeValue(t), timescale: 1_000_000_000), t, t))
        }
    }

    func stream(_ stream: SCStream, didStopWithError error: Error) {
        log("stream stopped: \(error)")
        exit(1)
    }
}

if args.count == 4, args[1] == "--companion", let w = Int(args[2]), let h = Int(args[3]) {
    runCompanion(width: w, height: h)
}
let capture = Capture()
Thread {
    var b: UInt8 = 0
    while read(0, &b, 1) == 1 {
        if b == UInt8(ascii: "b") {
            var kbps: UInt32 = 0
            guard read(0, &kbps, 4) == 4 else { break }
            capture.setBitrate(Int(UInt32(littleEndian: kbps)) * 1000)
        } else if b == UInt8(ascii: "a") {
            var tok: UInt32 = 0
            guard read(0, &tok, 4) == 4 else { break }
            capture.ack(Int(UInt32(littleEndian: tok)))
        } else if b == UInt8(ascii: "r") {
            capture.requestKey(refresh: true)
        } else {
            capture.requestKey()
        }
    }
    exit(0) // parent went away
}.start()
Task {
    do { try await capture.start() } catch { log("start failed: \(error) (grant Screen Recording permission to your terminal)"); exit(1) }
}
dispatchMain()
