package com.gameremote.gameremote

import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioTimestamp
import android.media.AudioTrack
import java.nio.ByteBuffer

/**
 * Plays AUDIO packets (format in server/src/video.rs: 48 kHz s16 PCM, 2.7 ms each from the Core Audio tap) on a
 * low-latency AudioTrack. The track's queue is the jitter buffer: after an underrun (or at start) we pad silence up to
 * targetMs before writing; a packet that would push the queue past maxQueueMs is dropped (bounds latency, absorbs
 * host/phone clock drift). With the host's SCK fallback (20 ms bursts up to 17 ms late) these need ~30/70.
 */
class AudioPlayer {
    private companion object {
        const val RATE = 48_000
        // Both include the phone's output pipeline (~16 ms: "queued" is measured to the DAC via AudioTimestamp).
        // The host reports how coarsely it delivers audio (header byte 3, ms): both grow by that, so a 10 ms burst
        // (Windows WASAPI) doesn't run the track dry the way the Mac's 2.7 ms pieces never do.
        const val BASE_TARGET_MS = 18
        const val BASE_MAX_MS = 40
        const val MAX_BURST_MS = 30
        const val MAX_EXTRA_MS = 60 // user's extra cushion (Settings: Sound smoothing)
        const val MAX_ADAPT_MS = 40 // cushion the player adds by itself after underruns
        const val ADAPT_STEP_MS = 8 // grown per dry spell
        const val ADAPT_GROW_GAP_US = 2_000_000L // one dry spell can tick the underrun counter several times, and a stall longer than any cushion is not worth chasing: at most one step per 2 s
        const val ADAPT_QUIET_US = 5_000_000L // no underrun for this long, then...
        const val ADAPT_DECAY_US = 500_000L // ...one ms is given back every 0.5 s (54 ms in about 30 s)
    }
    @Volatile var extraMs = 0
    private var adaptMs = 0 // grows when the track runs dry (Wi-Fi jitter), shrinks slowly while it doesn't
    private var adaptChangedUs = 0L // last decay step
    private var underrunUs = 0L // last underrun
    private var grewUs = 0L // last growth
    private var burstMs = 0
    private var targetMs = BASE_TARGET_MS
    private var maxQueueMs = BASE_MAX_MS

    private var track: AudioTrack? = null
    private var channels = 0
    private var written = 0L // frames written
    private var lastSeq = -1
    private val ts = AudioTimestamp()
    private var haveTs = false
    private var lastTsUs = 0L
    private var lastUnderruns = -1
    private var fadeIn = false // after a gap (underrun or drop): ramp the next packet up so the jump isn't a click
    private val silence = ByteArray(RATE * (BASE_TARGET_MS + MAX_BURST_MS + MAX_EXTRA_MS + MAX_ADAPT_MS) / 1000 * 4)

    private val lock = Object()
    private var packets = 0
    private var lost = 0
    private var dropped = 0
    private val latencies = ArrayList<Long>() // capture -> played, µs (phone clock, via AudioTrack timestamp)
    private val queues = ArrayList<Long>() // queued in the track when written, µs

    /** On the net thread. [offsetUs] = host - phone clock. */
    fun onPacket(b: ByteBuffer, len: Int, now: Long, offsetUs: Long) {
        val ch = b.get(2).toInt().coerceIn(1, 2)
        val seq = b.getInt(4)
        val burst = (b.get(3).toInt() and 0xff).coerceAtMost(MAX_BURST_MS)
        burstMs = burst
        if (adaptMs > 0 && now - underrunUs > ADAPT_QUIET_US && now - adaptChangedUs > ADAPT_DECAY_US) { adaptMs--; adaptChangedUs = now }
        recalc()
        val capPhone = b.getLong(8) - offsetUs
        val bytes = len - 24
        val frames = bytes / (2 * ch)
        val t = ensureTrack(ch)

        var gap = 0
        if (lastSeq >= 0) {
            val d = seq - lastSeq
            if (d <= 0 && d > -1000) return // late or duplicate
            if (d in 2..1000) gap = d - 1
        }
        lastSeq = seq

        // How much is queued in the track, and when will the next frame we write play?
        if (now - lastTsUs > 20_000) { haveTs = t.getTimestamp(ts); lastTsUs = now }
        val playedFrames = if (haveTs) ts.framePosition + (now - ts.nanoTime / 1000) * RATE / 1_000_000 else t.playbackHeadPosition.toLong()
        var queuedUs = maxOf(0L, written - playedFrames) * 1_000_000 / RATE
        val underruns = t.underrunCount
        if (underruns != lastUnderruns || written == 0L) { // ran dry: rebuild the cushion
            if (lastUnderruns >= 0 && underruns != lastUnderruns) {
                underrunUs = now
                if (now - grewUs > ADAPT_GROW_GAP_US) { adaptMs = minOf(adaptMs + ADAPT_STEP_MS, MAX_ADAPT_MS); grewUs = now; recalc() }
            }
            lastUnderruns = underruns
            fadeIn = true
            val padFrames = ((targetMs * 1000 - queuedUs) * RATE / 1_000_000).toInt()
            if (padFrames > 0) {
                val w = t.write(silence, 0, minOf(silence.size, padFrames * 2 * ch), AudioTrack.WRITE_NON_BLOCKING)
                if (w > 0) { written += w / (2 * ch); queuedUs += w / (2 * ch) * 1_000_000L / RATE }
                lastUnderruns = t.underrunCount
            }
        }
        if (gap > 0) fadeIn = true
        if (queuedUs > maxQueueMs * 1000) { fadeIn = true; synchronized(lock) { dropped++; packets++; lost += gap }; return }

        if (fadeIn) { // ~2 ms linear ramp, in place in the receive buffer
            fadeIn = false
            val ramp = minOf(frames, 96)
            for (i in 0 until ramp) for (c in 0 until ch) {
                val at = 24 + (i * ch + c) * 2
                b.putShort(at, (b.getShort(at) * i / ramp).toShort())
            }
        }
        val n = t.write(b.array(), 24, frames * 2 * ch, AudioTrack.WRITE_NON_BLOCKING)
        if (n <= 0) { synchronized(lock) { dropped++ }; return }
        written += n / (2 * ch)
        synchronized(lock) {
            packets++
            lost += gap
            queues += queuedUs
            if (haveTs) latencies += now + queuedUs - capPhone // plays once what's queued ahead of it has played
        }
    }

    private fun recalc() {
        targetMs = BASE_TARGET_MS + burstMs + extraMs + adaptMs
        maxQueueMs = BASE_MAX_MS + burstMs + extraMs + adaptMs
    }

    private fun ensureTrack(ch: Int): AudioTrack {
        track?.let { if (ch == channels) return it; it.release() }
        val mask = if (ch == 2) AudioFormat.CHANNEL_OUT_STEREO else AudioFormat.CHANNEL_OUT_MONO
        val min = AudioTrack.getMinBufferSize(RATE, mask, AudioFormat.ENCODING_PCM_16BIT)
        val t = AudioTrack.Builder()
            .setAudioAttributes(AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_GAME)
                .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC).build())
            .setAudioFormat(AudioFormat.Builder().setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                .setSampleRate(RATE).setChannelMask(mask).build())
            .setPerformanceMode(AudioTrack.PERFORMANCE_MODE_LOW_LATENCY)
            .setTransferMode(AudioTrack.MODE_STREAM)
            .setBufferSizeInBytes(maxOf(min, RATE * (BASE_MAX_MS + MAX_BURST_MS + MAX_EXTRA_MS + MAX_ADAPT_MS + 20) / 1000 * 2 * ch))
            .build()
        t.play()
        track = t
        channels = ch
        written = 0
        haveTs = false
        return t
    }

    fun release() { track?.release(); track = null }

    fun takeStats(windowSec: Double): String = synchronized(lock) {
        fun ms(us: Long) = "%.1f".format(us / 1000.0)
        fun pcts(l: List<Long>): String {
            if (l.isEmpty()) return "-"
            val s = l.sorted()
            return "${ms(s[(s.size - 1) / 2])}/${ms(s[((s.size - 1) * .99).toInt()])}"
        }
        val t = track
        val line = "audio ${(packets / windowSec).toInt()} pkt/s lost $lost dropped $dropped  " +
            "underruns ${t?.underrunCount ?: 0} (cushion +$adaptMs ms)  p50/p99 ms: capture→played ${pcts(latencies)}  queued ${pcts(queues)}  " +
            (if (t != null) "track ${t.bufferSizeInFrames * 1000 / RATE} ms ${if (t.performanceMode == AudioTrack.PERFORMANCE_MODE_LOW_LATENCY) "LL" else "normal"}" else "")
        packets = 0; lost = 0; dropped = 0; latencies.clear(); queues.clear()
        line
    }
}
