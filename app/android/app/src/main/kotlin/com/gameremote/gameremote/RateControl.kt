package com.gameremote.gameremote

/**
 * Delay-based encoder bitrate control (the idea behind WebRTC's GCC, much simplified).
 * The phone sees each frame's one-way delay (clock-synced). When the network can't carry the stream, packets
 * queue somewhere and that delay grows above its recent minimum: cut the bitrate below what is actually
 * arriving so the queue drains. While the queue stays empty, probe upward 5% every 100 ms.
 */
class RateControl {
    private var maxKbps = 12_000
    private var minKbps = 1_000
    private var adaptive = true // off: hold at maxKbps
    var targetKbps = 12_000
        private set
    var queueUs = 0L // smoothed one-way delay above the baseline: how long packets sit in some queue
        private set
    var rateKbps = 0 // what actually arrived in the last decision window
        private set

    private var minOwd = Long.MAX_VALUE // baseline = min over the current and previous 5 s block
    private var minOwdPrev = Long.MAX_VALUE
    private var blockStartUs = 0L
    private var bytes = 0L
    private var lastDecideUs = 0L
    private var lastDecreaseUs = -1_000_000_000L // long ago: the first decision may cut at once
    private var fresh = false // a frame measured the queue since the last decision

    /** From the Settings screen; the new target goes out with the next periodic resend (<= 1 s). */
    fun configure(maxK: Int, minK: Int, adapt: Boolean) {
        maxKbps = maxK; minKbps = minOf(minK, maxK); adaptive = adapt
        targetKbps = if (adapt) targetKbps.coerceIn(minKbps, maxKbps) else maxKbps
    }

    /** A frame arrived whole without a retransmit (those carry repair delay, not queue delay). */
    fun onFrame(now: Long, owdUs: Long, frameBytes: Int) {
        if (now - blockStartUs > 5_000_000) { minOwdPrev = minOwd; minOwd = Long.MAX_VALUE; blockStartUs = now }
        minOwd = minOf(minOwd, owdUs)
        queueUs = (queueUs * 7 + (owdUs - minOf(minOwd, minOwdPrev))) / 8
        fresh = true
    }

    /** Every packet's bytes, retransmits included: they use the link too. */
    fun onBytes(n: Int) { bytes += n }

    /** Call often; decides every 100 ms. Returns the new target when it changed. */
    fun decide(now: Long): Int? {
        if (!adaptive) return null
        if (lastDecideUs == 0L) { lastDecideUs = now; bytes = 0; return null }
        val dt = now - lastDecideUs
        if (dt < 100_000) return null
        lastDecideUs = now
        rateKbps = (bytes * 8_000 / dt).toInt()
        bytes = 0
        val old = targetKbps
        // No frame got through: queueUs is stale and the arrival rate says nothing about the link. Hold.
        if (!fresh) return null
        fresh = false
        if (queueUs > 15_000 && now - lastDecreaseUs > 200_000) {
            // Below what fits, so the queue drains; but at most halve per step: with little arriving (a burst
            // on a quiet screen) the arrival rate says nothing about the link.
            targetKbps = maxOf(rateKbps * 85 / 100, targetKbps / 2).coerceIn(minKbps, targetKbps)
            lastDecreaseUs = now
        } else if (queueUs < 5_000 && now - lastDecreaseUs > 1_000_000) {
            targetKbps = minOf(maxKbps, targetKbps * 105 / 100 + 100)
        }
        return targetKbps.takeIf { it != old }
    }
}
