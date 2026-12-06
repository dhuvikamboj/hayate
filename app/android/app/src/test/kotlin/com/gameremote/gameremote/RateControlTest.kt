package com.gameremote.gameremote

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class RateControlTest {
    /** Feeds 100 ms of 60 fps frames at `kbps` with the given one-way delay, then decides. */
    private fun RateControl.window(t0: Long, kbps: Int, owdUs: Long): Int? {
        val perFrame = kbps * 1000 / 8 / 60
        for (i in 0 until 6) { onBytes(perFrame); onFrame(t0 + i * 16_667L, owdUs, perFrame) }
        return decide(t0 + 100_000)
    }

    @Test
    fun cutsBelowArrivalRateWhenQueueGrows_thenProbesUp() {
        val rc = RateControl().apply { configure(20_000, 1_000, true) }
        rc.decide(0)
        var t = 0L
        repeat(50) { rc.window(t, 8_000, 5_000); t += 100_000 } // clean: baseline 5 ms, stays at max
        assertEquals(20_000, rc.targetKbps)
        repeat(8) { rc.window(t, 5_000, 60_000); t += 100_000 } // link full: delay +55 ms (halving, then 85%)
        assertTrue("cut to ${rc.targetKbps}", rc.targetKbps in 3_000..4_500) // ~85% of the 5 Mbps arriving
        repeat(30) { rc.window(t, 4_000, 5_000); t += 100_000 } // queue drained: climbs back up
        assertTrue(rc.targetKbps > 4_500)
        val held = rc.targetKbps
        rc.decide(t + 500_000) // half a second with no frames at all
        assertEquals(held, rc.targetKbps) // no evidence, no change
        assertNull(RateControl().decide(0)) // first call only starts the clock
        val quiet = RateControl().apply { configure(20_000, 1_000, true) }
        quiet.decide(0)
        quiet.window(0, 100, 5_000)
        quiet.window(100_000, 100, 60_000) // queue spike while almost nothing arrives
        assertEquals(6_000, quiet.targetKbps) // halved from the 12 Mbps start, not cut to the 85 kbps that arrived
    }
}
