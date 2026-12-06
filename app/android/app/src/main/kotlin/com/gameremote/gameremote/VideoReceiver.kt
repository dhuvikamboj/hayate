package com.gameremote.gameremote

import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaFormat
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.view.Surface
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetAddress
import java.net.SocketTimeoutException
import java.nio.ByteBuffer
import java.nio.ByteOrder

/**
 * Receives VIDEO packets (format in server/src/video.rs), reassembles frames, decodes with
 * MediaCodec straight onto [surface] (a SurfaceView: composited by the system, not by Flutter).
 * Also keeps the host<->phone clock offset so every host timestamp can be placed on our clock.
 */
class VideoReceiver(
    private val host: InetAddress,
    private val port: Int,
    private val surface: Surface,
    code: String,
    private val onVideoSize: (Int, Int) -> Unit,
) {
    @Volatile private var running = true
    val auth = Auth(code, "video") { runCatching { sock.send(DatagramPacket(it, it.size, host, port)) } }
    private val sock = DatagramSocket().apply {
        receiveBufferSize = 4 shl 20 // a keyframe arrives as a burst of 100+ packets
        soTimeout = 2 // the repair timers below run between packets
    }
    private val lock = Object()
    private val stats = Stats()

    // ---- clock sync: offset = host - phone, from the lowest-RTT ping in the last 2 s ----
    private val samples = ArrayDeque<LongArray>() // [phoneTimeUs, rttUs, offsetUs]
    @Volatile private var offsetUs = 0L
    @Volatile private var syncRttUs = -1L

    // ---- reassembly + loss repair ----
    // Frames are fed strictly in order. A missing packet is NACKed (host resends it, ~1 RTT); only a frame
    // that can't be repaired within GIVE_UP_US costs a recovery point: an LTR refresh (a P frame predicted
    // only from frames we ACKed, so the decoder already has them) when the host can make one, else a keyframe.
    private class Frame(val id: Int, val firstUs: Long) {
        var count = -1 // -1: we only know the frame exists (a later one arrived), none of its packets yet
        var parts = arrayOfNulls<ByteArray>(0)
        var key = false
        var ltr = false // host wants an ACK once fed
        var refresh = false // LTR refresh: a recovery point if the decoder holds our ACKed frames
        var w = 0
        var h = 0
        var host = LongArray(4)
        var got = 0
        var bytes = 0
        var recvUs = 0L
        var firstPktUs = 0L // arrival of the first packet we got
        var maxIdx = -1 // highest packet index received: holes below it are lost, not late
        var nacks = 0
        var lastNackUs = 0L
        var askedRefresh = false
        val complete get() = got == count
    }
    private val partial = HashMap<Int, Frame>() // not fed yet: complete, incomplete, or known-missing
    private var lastRepairUs = 0L
    private var newestId = 0 // newest frame any packet arrived for: older frames' holes are lost, not late
    private val rate = RateControl()
    @Volatile private var audioOn = true
    @Volatile private var videoOn = true // off: controller only; video packets are dropped unread and the host is asked for its lowest bitrate

    @Volatile private var width = 1280 // max stream width asked of the host (RESOLUTION, resent with the bitrate)

    // Streaming tweaks from the Settings screen.
    @Volatile private var ltrOn = true // off: never ACK LTR frames, so recovery is always a keyframe
    @Volatile private var maxNacks = 4 // 0 = no retransmit requests
    @Volatile private var giveUpUs = 50_000L
    @Volatile private var lowLatency = true // applies when the decoder is created (connect, size change)

    fun tune(ltr: Boolean, nack: Boolean, giveUpMs: Int, lowLat: Boolean, audioExtraMs: Int) {
        ltrOn = ltr
        maxNacks = if (nack) MAX_NACKS else 0
        giveUpUs = giveUpMs * 1000L
        lowLatency = lowLat
        audio.extraMs = audioExtraMs
    }

    fun configure(maxKbps: Int, minKbps: Int, adaptive: Boolean, audio: Boolean, video: Boolean, widthPx: Int) {
        width = widthPx
        if (video) rate.configure(maxKbps, minKbps, adaptive) else rate.configure(500, 500, false)
        audioOn = audio
        videoOn = video
    }
    private val audio = AudioPlayer()
    private var lastRateSentUs = 0L
    private var lastFed = 0
    private var haveFed = false
    private var needKey = true // waiting for a recovery point (keyframe, or LTR refresh if refreshOk)
    private var refreshOk = false // this decoder instance was fed ACKed frames
    private var lastKeyReqUs = 0L
    private var brokenSinceUs = 0L // first loss not yet repaired by a keyframe (0 = picture fine)

    // ---- decoder ----
    private var codec: MediaCodec? = null
    private var codecW = 0
    private var codecH = 0
    @Volatile private var decoderInfo = "-"
    @Volatile private var rawRender = "-"
    private val callbackThread = HandlerThread("video-render").apply { start() }

    /** Per-frame timestamps, all on the phone clock: host ones are converted with offsetUs. */
    private class Times(val host: LongArray, val recv: Long) { var queued = 0L; var decoded = 0L }
    private val inFlight = HashMap<Int, Times>()
    private var inDecoder = 0 // fed but not yet out (under lock): >0 at feed time = this frame queues

    private val netThread = Thread(::netLoop, "video-net").apply { priority = Thread.MAX_PRIORITY; start() }

    fun stop() {
        running = false
    }

    private companion object {
        const val TAIL_US = 20_000L // a frame's last packets missing and nothing newer arrived (idle screen)
        const val MAX_NACKS = 4
        const val GIVE_UP_US = 50_000L // then fall back to a keyframe
    }

    private fun nowUs() = System.nanoTime() / 1000 // CLOCK_MONOTONIC, same as Dart's Timeline.now

    private fun netLoop() {
        val buf = ByteArray(2048)
        val plain = ByteArray(2048)
        val pkt = DatagramPacket(buf, buf.size)
        var pingSeq = 0
        var lastPingUs = 0L
        try {
            while (running) {
                val now = nowUs()
                if (now - lastPingUs > 100_000) { // 10 Hz: clock sync + tells host where to send video
                    val b = ByteBuffer.allocate(16).order(ByteOrder.LITTLE_ENDIAN)
                    b.put(5).put(1).putShort(0).putInt(++pingSeq).putLong(now)
                    send(b.array())
                    lastPingUs = now
                }
                if (now - lastRepairUs >= 1_000) { repair(now); lastRepairUs = now }
                try {
                    sock.receive(pkt)
                } catch (_: SocketTimeoutException) {
                    continue
                }
                val recv = nowUs()
                val n = auth.open(buf, pkt.length, plain)
                val dt = nowUs() - recv
                openUs += dt; openN++; if (dt > openMax) openMax = dt
                if (n < 1) continue
                val b = ByteBuffer.wrap(plain, 0, n).order(ByteOrder.LITTLE_ENDIAN)
                when (plain[0].toInt()) {
                    6 -> if (n == 24) onPong(b, recv)
                    3 -> if (videoOn && n > 48) onVideo(b, n, recv)
                    10 -> if (audioOn && n > 24) audio.onPacket(b, n, recv, offsetUs)
                }
            }
        } finally {
            sock.close()
            audio.release()
            synchronized(lock) { codec?.let { runCatching { it.stop(); it.release() } }; codec = null }
            callbackThread.quitSafely()
        }
    }

    private fun send(bytes: ByteArray) {
        auth.seal(bytes)?.let { runCatching { sock.send(DatagramPacket(it, it.size, host, port)) } }
    }

    private fun onPong(b: ByteBuffer, recv: Long) {
        val tPhone = b.getLong(8)
        val tHost = b.getLong(16)
        val rtt = recv - tPhone
        samples.addLast(longArrayOf(recv, rtt, tHost - tPhone - rtt / 2))
        while (samples.first()[0] < recv - 2_000_000) samples.removeFirst()
        val best = samples.minBy { it[1] }
        offsetUs = best[2]
        syncRttUs = best[1]
    }

    private fun onVideo(b: ByteBuffer, len: Int, recv: Long) {
        val id = b.getInt(4)
        if (haveFed && Math.abs(id - lastFed) > 1000) { haveFed = false; needKey = true; refreshOk = false; partial.clear(); newestId = 0 } // host restarted
        if (haveFed && id - lastFed <= 0) return // already fed (a late duplicate or retransmit)
        if (partial.size > 64) { partial.clear(); needKey = true; requestKey(recv) } // nothing is completing
        val idx = b.getShort(8).toInt() and 0xffff
        val count = b.getShort(10).toInt() and 0xffff
        if (idx >= count) return
        val f = partial.getOrPut(id) { Frame(id, recv) }
        if (f.count < 0) {
            f.firstPktUs = recv
            f.count = count
            f.parts = arrayOfNulls(count)
            val flags = b.get(2).toInt()
            f.key = flags and 1 != 0
            f.ltr = flags and 2 != 0
            f.refresh = flags and 4 != 0
            f.w = b.getShort(12).toInt() and 0xffff
            f.h = b.getShort(14).toInt() and 0xffff
            f.host = longArrayOf(b.getLong(16), b.getLong(24), b.getLong(32), b.getLong(40))
        }
        rate.onBytes(len)
        if (idx >= f.count || f.parts[idx] != null) return
        if (id - newestId > 0 || newestId == 0) newestId = id
        f.maxIdx = maxOf(f.maxIdx, idx)
        f.parts[idx] = b.array().copyOfRange(48, len)
        f.bytes += len - 48
        f.got++
        f.recvUs = recv
        if (!f.complete) return
        if (f.nacks > 0) synchronized(lock) { stats.repaired++ }
        // Delay of the frame's *first* packet: what earlier traffic left queued, without this frame's own
        // transmission time (a big frame on a slow link isn't congestion). Keyframes and repaired frames
        // are left out: bursts and repair delay, not queue.
        else if (!f.key) rate.onFrame(recv, f.firstPktUs - (f.host[3] - offsetUs), f.bytes)
        pump()
    }

    /** Feed every frame that is now in order. */
    private fun pump() {
        while (true) {
            if (needKey) {
                val k = partial.values.filter { it.complete && isRecovery(it) }.maxByOrNull { it.id } ?: return
                val older = partial.keys.filter { it - k.id < 0 }
                synchronized(lock) { stats.skipped += older.count { partial[it]!!.complete } }
                partial.keys.removeAll(older.toSet())
                partial.remove(k.id)
                needKey = false
                lastFed = k.id
                haveFed = true
                feed(k)
                continue
            }
            val f = partial[lastFed + 1] ?: return
            if (!f.complete) return
            partial.remove(f.id)
            lastFed = f.id
            feed(f)
        }
    }

    private fun isRecovery(f: Frame) = f.key || (f.refresh && refreshOk && haveFed && f.id - lastFed > 0)

    /** Runs every ~1 ms: bitrate control, NACK what's lost, give up on what can't be repaired. */
    private fun repair(now: Long) {
        val newRate = rate.decide(now)
        if (newRate != null || now - lastRateSentUs > 1_000_000) { // resend now and then: the host may restart
            val b = ByteBuffer.allocate(8).order(ByteOrder.LITTLE_ENDIAN)
            b.put(8).put(1).putShort(0).putInt(rate.targetKbps)
            send(b.array())
            send(ByteBuffer.allocate(8).order(ByteOrder.LITTLE_ENDIAN).put(18).put(1).putShort(0).putInt(width).array())
            lastRateSentUs = now
        }
        // On a congested link packets are late, not lost: every timer leaves room for the queue.
        val q = rate.queueUs
        if (needKey && videoOn) requestKey(now) // rate-limited inside
        if (haveFed && !needKey) {
            // The next frame in order never showed up but later ones did: it was lost whole.
            if (partial[lastFed + 1] == null && partial.keys.any { it - lastFed > 1 }) partial[lastFed + 1] = Frame(lastFed + 1, now)
            val next = partial[lastFed + 1]
            // Recovery in parallel with repair: once the first NACK didn't fix the next frame, ask for an LTR
            // refresh now (~1 frame + RTT away) instead of after GIVE_UP_US. If NACK wins anyway, the refresh is
            // just a P frame fed in order; if the refresh arrives first, jump to it at once.
            if (next != null && refreshOk && next.nacks >= 2 && !next.askedRefresh) {
                next.askedRefresh = true
                requestKey(now, broken = false)
            }
            val refreshReady = next != null && refreshOk && partial.values.any { it.complete && it.refresh && it.id - next.id > 0 }
            if (next != null && (refreshReady || now - next.firstUs > giveUpUs + 2 * q)) {
                synchronized(lock) { stats.gaveUp++ }
                if (brokenSinceUs == 0L) brokenSinceUs = next.firstUs
                needKey = true
                requestKey(now)
                partial.values.removeAll { !it.key && !it.refresh }
            }
        }
        val retryUs = maxOf(4_000L, 2 * syncRttUs + q)
        for (f in partial.values) {
            if (f.complete || f.nacks >= maxNacks || now - f.lastNackUs < retryUs) continue
            if (needKey && !f.key && !f.refresh) continue // waiting for a recovery point: only that is worth repairing
            // Only what is evidently lost: packets arrive in order, so a hole is a loss once something sent
            // after it has arrived (a later packet of this frame, or any newer frame). The frame's tail
            // has no such evidence until the next frame comes; on an idle screen a timeout covers it.
            val newer = newestId - f.id > 0
            val tailTimedOut = now - maxOf(f.firstUs, f.recvUs) > TAIL_US + q
            val miss = when {
                f.count < 0 -> emptyList() // known only from a newer frame: ask for all of it
                newer || tailTimedOut -> (0 until f.count).filter { f.parts[it] == null }
                else -> (0 until f.maxIdx).filter { f.parts[it] == null }
            }.take(600)
            if (f.count >= 0 && miss.isEmpty()) continue
            nack(f, miss)
            f.nacks++
            f.lastNackUs = now
        }
    }

    private fun nack(f: Frame, miss: List<Int>) {
        val b = ByteBuffer.allocate(8 + 2 * miss.size).order(ByteOrder.LITTLE_ENDIAN)
        b.put(7).put(1).putShort(miss.size.toShort()).putInt(f.id)
        for (i in miss) b.putShort(i.toShort())
        send(b.array())
        synchronized(lock) { stats.nacked += maxOf(1, miss.size) }
    }

    private fun requestKey(now: Long, broken: Boolean = true) {
        if (broken && brokenSinceUs == 0L) brokenSinceUs = now
        if (now - lastKeyReqUs < 100_000) return // a keyframe takes a while (big encode, repaired by NACK too)
        lastKeyReqUs = now
        send(byteArrayOf(4, 1, if (refreshOk && haveFed) 1 else 0, 0))
        synchronized(lock) { stats.keyRequests++ }
    }

    private fun feed(f: Frame) {
        val c = ensureCodec(f.w, f.h)
        val i = c.dequeueInputBuffer(2_000)
        if (i < 0) { // decoder backed up: drop and restart from a keyframe
            needKey = true
            requestKey(nowUs())
            return
        }
        val in_ = c.getInputBuffer(i)!!
        in_.clear()
        if (f.bytes > in_.capacity()) { // shouldn't happen with KEY_MAX_INPUT_SIZE, but never crash on it
            c.queueInputBuffer(i, 0, 0, 0, 0)
            needKey = true
            return
        }
        for (p in f.parts) in_.put(p!!)
        synchronized(lock) {
            if ((f.key || f.refresh) && brokenSinceUs != 0L) { stats.recoveries += nowUs() - brokenSinceUs; brokenSinceUs = 0 }
            if (f.refresh) stats.refreshes++
            inFlight[f.id] = Times(f.host, f.recvUs).also { it.queued = nowUs() }
            if (inDecoder > 0) stats.queuedFeeds++
            stats.depthMax = maxOf(stats.depthMax, inDecoder)
            inDecoder++
            stats.frames++
            stats.bytes += f.bytes
            if (inFlight.size > 120) inFlight.keys.minOrNull()?.let { inFlight.remove(it) }
        }
        c.queueInputBuffer(i, 0, f.bytes, f.id.toLong() and 0xffffffffL, 0)
        if (f.ltr && ltrOn) {
            refreshOk = true
            send(ByteBuffer.allocate(8).order(ByteOrder.LITTLE_ENDIAN).put(9).put(1).putShort(0).putInt(f.id).array())
        }
    }

    private fun ensureCodec(w: Int, h: Int): MediaCodec {
        codec?.let { if (w == codecW && h == codecH) return it }
        synchronized(lock) { codec?.let { runCatching { it.stop(); it.release() } }; inDecoder = 0 }
        refreshOk = false
        val c = MediaCodec.createDecoderByType(MediaFormat.MIMETYPE_VIDEO_AVC)
        val name = c.name.lowercase()
        val ll = Build.VERSION.SDK_INT >= 30 && c.codecInfo.getCapabilitiesForType(MediaFormat.MIMETYPE_VIDEO_AVC)
            .isFeatureSupported(MediaCodecInfo.CodecCapabilities.FEATURE_LowLatency)
        decoderInfo = "${c.name}${if (ll) " LL" else ""}"
        val fmt = MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, w, h).apply {
            if (lowLatency && Build.VERSION.SDK_INT >= 30) setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
            setInteger(MediaFormat.KEY_PRIORITY, 0) // realtime
            setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, w * h) // room for big keyframes
            // Vendor switches for decoders that ignore the generic KEY_LOW_LATENCY
            // (same keys Moonlight uses). Only set on the matching vendor's decoder.
            when {
                !lowLatency -> {}
                "exynos" in name -> setInteger("vendor.rtc-ext-dec-low-latency.enable", 1)
                "qti" in name || "qcom" in name -> {
                    setInteger("vendor.qti-ext-dec-low-latency.enable", 1)
                    setInteger("vendor.qti-ext-dec-picture-order.enable", 1)
                }
            }
        }
        // Fires when the frame actually reached the display: the true end of the pipeline.
        c.setOnFrameRenderedListener({ _, pts, t -> onShown(pts.toInt(), renderTimeUs(t)) }, Handler(callbackThread.looper))
        c.configure(fmt, surface, null, 0)
        c.start()
        codec = c
        codecW = w
        codecH = h
        onVideoSize(w, h)
        Thread({ drain(c) }, "video-out").apply { priority = Thread.MAX_PRIORITY; start() }
        return c
    }

    private fun drain(c: MediaCodec) {
        var info = MediaCodec.BufferInfo()
        var next = MediaCodec.BufferInfo()
        try {
            while (running && codec === c) {
                var i = c.dequeueOutputBuffer(info, 10_000)
                if (i < 0) continue
                // Backlog guard: after a stall several frames come out back to back. Show only the
                // newest; queueing the rest on the surface would delay every later frame by a vsync each.
                while (true) {
                    val id = info.presentationTimeUs.toInt()
                    synchronized(lock) { inFlight[id]?.decoded = nowUs(); if (inDecoder > 0) inDecoder-- }
                    val j = c.dequeueOutputBuffer(next, 0)
                    if (j < 0) break
                    c.releaseOutputBuffer(i, false)
                    synchronized(lock) { inFlight.remove(id); stats.late++ }
                    i = j
                    info = next.also { next = info }
                }
                c.releaseOutputBuffer(i, true) // render now, no scheduling
            }
        } catch (_: IllegalStateException) { } // codec released under us
    }

    /**
     * The API says System.nanoTime() nanoseconds, but vendors differ (this Samsung reports a value
     * that is not ns). Pick the unit that lands within 1 s of now; -1 if none does.
     */
    private fun renderTimeUs(t: Long): Long {
        val now = nowUs()
        for (us in longArrayOf(t / 1000, t, t * 1000)) if (us in (now - 1_000_000)..now) return us
        rawRender = "n/a on this device" // e.g. Samsung SM-E146B passes the frame's pts here, not a render time
        return -1
    }

    private fun onShown(id: Int, shownUs: Long) {
        synchronized(lock) {
            val t = inFlight.remove(id) ?: return
            if (t.decoded == 0L) return
            // Some decoders (the emulator's) report render times on another clock: if the value
            // is impossible, end the pipeline at "decoded" and leave the display stage unknown.
            val shownOk = shownUs >= t.decoded && shownUs - t.decoded < 500_000
            val off = offsetUs
            val (cap, del, enc, sent) = t.host
            stats.add(
                decodedTotal = t.decoded - (cap - off),
                shownTotal = if (shownOk) shownUs - (cap - off) else null,
                stages = longArrayOf(del - cap, enc - del, sent - enc, t.recv - (sent - off), t.decoded - t.recv),
            )
        }
    }

    private class Stats {
        var frames = 0
        var bytes = 0L
        var skipped = 0
        var keyRequests = 0
        var refreshes = 0 // LTR refresh frames fed
        var late = 0 // decoded but not shown: a newer frame was already decoded
        var queuedFeeds = 0 // frames fed while another was still in the decoder
        var nacked = 0 // packets asked for again
        var repaired = 0 // frames completed thanks to a retransmit
        var gaveUp = 0 // frames that couldn't be repaired in time: cost a keyframe
        var depthMax = 0
        val recoveries = ArrayList<Long>() // loss detected -> keyframe fed, µs: how long the picture froze
        val decodedTotals = ArrayList<Long>()
        val shownTotals = ArrayList<Long>() // only frames with a believable render timestamp
        val stageSums = LongArray(5)

        fun add(decodedTotal: Long, shownTotal: Long?, stages: LongArray) {
            decodedTotals += decodedTotal
            shownTotal?.let { shownTotals += it }
            for (i in stages.indices) stageSums[i] += stages[i]
        }
    }

    /** Stats lines since the last call, then resets. */
    private var openUs = 0L; private var openN = 0; private var openMax = 0L

    fun takeStats(windowSec: Double): String = synchronized(lock) {
        val s = stats
        fun ms(us: Long) = "%.1f".format(us / 1000.0)
        fun pcts(l: List<Long>): String {
            if (l.isEmpty()) return "-"
            val t = l.sorted()
            return "${ms(t[(t.size - 1) / 2])}/${ms(t[((t.size - 1) * .99).toInt()])}"
        }
        val n = s.decodedTotals.size.coerceAtLeast(1)
        val st = s.stageSums.map { ms(it / n) }
        val shownPct = if (s.decodedTotals.isEmpty()) 0 else 100 * s.shownTotals.size / s.decodedTotals.size
        val line = "video ${(s.frames / windowSec).toInt()} fps ${"%.1f".format(s.bytes * 8 / windowSec / 1e6)} Mbps  " +
            "p50/p99 ms: capture→decoded ${pcts(s.decodedTotals)}  " +
            (if (shownPct > 0) "→shown ${pcts(s.shownTotals)} (${shownPct}% timed)  " else "") +
            "clock ±${if (syncRttUs < 0) "-" else ms(syncRttUs / 2)}  " +
            "rate ${"%.1f".format(rate.targetKbps / 1000.0)} (in ${"%.1f".format(rate.rateKbps / 1000.0)}) Mbps q ${ms(rate.queueUs)}\n" +
            "cap ${st[0]}  enc ${st[1]}  send ${st[2]}  net ${st[3]}  dec ${st[4]} ms  " +
            "freeze ${s.recoveries.size}x ${if (s.recoveries.isEmpty()) "-" else "${ms(s.recoveries.sum() / s.recoveries.size)}/${ms(s.recoveries.max())}"} ms  " +
            "key req ${s.keyRequests} ltr ${s.refreshes} skipped ${s.skipped} late ${s.late}  " +
            "depth ${s.depthMax}  nack ${s.nacked} fixed ${s.repaired} gave up ${s.gaveUp}   $decoderInfo"
        s.frames = 0; s.bytes = 0; s.skipped = 0; s.keyRequests = 0; s.refreshes = 0; s.late = 0; s.queuedFeeds = 0; s.depthMax = 0; s.nacked = 0; s.repaired = 0; s.gaveUp = 0; s.recoveries.clear()
        s.decodedTotals.clear(); s.shownTotals.clear(); s.stageSums.fill(0)
        val au = "auth ${if (auth.status == "ok") "on" else "off"} open avg ${if (openN > 0) openUs / openN else 0} max $openMax us drops ${auth.drops}"
        openUs = 0; openN = 0; openMax = 0
        line + "\n" + au + "\n" + audio.takeStats(windowSec)
    }
}
