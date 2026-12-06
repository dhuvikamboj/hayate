package com.gameremote.gameremote

import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.VibrationEffect
import android.os.Vibrator

/**
 * Plays the game's rumble on the phone's one vibrator, imitating an Xbox 360 pad's two motors:
 *  - large motor (heavy, low rumble): a steady, strong vibration
 *  - small motor (light, fast buzz): quick pulses
 *  - both: steady at the large strength with a boost on every pulse
 * The host repeats its request every 500 ms while the game rumbles, so a pattern is only restarted when the
 * request changes, and a watchdog stops the motor if the host goes quiet (lost "off" packet, Wi-Fi drop).
 */
class Rumble(private val vibrator: () -> Vibrator) {
    companion object {
        const val WATCHDOG_MS = 1200L

        /** (timings ms, amplitudes 1..255 or 0 for off) of a pattern that loops; null = silence. */
        fun plan(large: Int, small: Int): Pair<LongArray, IntArray>? {
            val l = large.coerceIn(0, 255); val s = small.coerceIn(0, 255)
            return when {
                l == 0 && s == 0 -> null
                s == 0 -> Pair(longArrayOf(600), intArrayOf(l))
                l == 0 -> Pair(longArrayOf(35, 30), intArrayOf(s, 0))
                else -> Pair(longArrayOf(50, 50), intArrayOf(maxOf(l, s), l))
            }
        }
    }

    private val handler = Handler(Looper.getMainLooper())
    private val stop = Runnable { cancel() }
    private var key = 0

    /** Any thread. [large] and [small]: 0..255 after the user's strength setting. */
    @Synchronized fun set(large: Int, small: Int) {
        handler.removeCallbacks(stop)
        val k = (large shl 8) or small
        val p = plan(large, small)
        if (p == null) { cancel(); return }
        handler.postDelayed(stop, WATCHDOG_MS)
        if (k == key) return // same request again: let the running pattern continue
        key = k
        val effect = VibrationEffect.createWaveform(p.first, p.second, 0)
        // Not USAGE_TOUCH: Android drops those when the system's "touch feedback" is off.
        if (Build.VERSION.SDK_INT >= 33) vibrator().vibrate(effect, android.os.VibrationAttributes.createForUsage(android.os.VibrationAttributes.USAGE_MEDIA))
        else @Suppress("DEPRECATION") vibrator().vibrate(effect, android.media.AudioAttributes.Builder().setUsage(android.media.AudioAttributes.USAGE_GAME).build())
    }

    @Synchronized fun cancel() {
        handler.removeCallbacks(stop)
        if (key != 0) vibrator().cancel()
        key = 0
    }
}
