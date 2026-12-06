package com.gameremote.gameremote

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class RumblePlanTest {
    @Test fun silence() = assertNull(Rumble.plan(0, 0))

    @Test fun largeMotorOnlyIsSteady() {
        val p = Rumble.plan(200, 0)!!
        assertArrayEquals(intArrayOf(200), p.second); assertEquals(1, p.first.size)
    }

    @Test fun smallMotorOnlyPulses() {
        val p = Rumble.plan(0, 120)!!
        assertArrayEquals(intArrayOf(120, 0), p.second); assertEquals(2, p.first.size)
    }

    @Test fun bothMotorsBoostOnEveryPulse() {
        val p = Rumble.plan(90, 200)!!
        assertArrayEquals(intArrayOf(200, 90), p.second) // boost to the stronger one, then back to the large level
        val q = Rumble.plan(255, 10)!!
        assertArrayEquals(intArrayOf(255, 255), q.second)
    }

    @Test fun valuesAreClamped() {
        assertArrayEquals(intArrayOf(255), Rumble.plan(999, 0)!!.second)
        assertNull(Rumble.plan(-5, -5))
    }
}
