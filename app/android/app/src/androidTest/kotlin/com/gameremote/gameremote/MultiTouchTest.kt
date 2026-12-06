package com.gameremote.gameremote

import android.os.SystemClock
import android.util.Log
import android.view.MotionEvent
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import java.net.InetAddress

/**
 * Feeds real multi-pointer MotionEvents through InputLink.onTouch (the code behind the on-screen pad) and checks the
 * pad state it produces. Sends to loopback, so no host is involved. Run: see README "Testing".
 */
@RunWith(AndroidJUnit4::class)
class MultiTouchTest {
    private val density = 2.8125f
    private val wPx = 2408
    private val hPx = 1080
    private val w = wPx / density
    private val h = hPx / density

    // Same formulas as InputLink.layout / Layout in lib/main.dart, converted to pixels.
    private fun px(x: Float, y: Float) = Pair(x * density, y * density)
    private val ax = w - 0.28f * h; private val ay = 0.62f * h; private val d = 0.16f * h
    private val pxx = 0.38f * w; private val pyy = 0.70f * h; private val dd = 0.12f * h
    private val top = 0.12f * h
    private val Y = px(ax, ay - d); private val A = px(ax, ay + d); private val X = px(ax - d, ay); private val B = px(ax + d, ay)
    private val UP = px(pxx, pyy - dd); private val DOWN = px(pxx, pyy + dd); private val LEFT = px(pxx - dd, pyy); private val RIGHT = px(pxx + dd, pyy)
    private val LB = px(0.36f * h, top); private val RB = px(w - 0.36f * h, top)
    private val GUIDE = px(w / 2, 0.30f * h)
    private val lc = px(0.36f * h, 0.68f * h); private val rc = px(0.60f * w, 0.70f * h) // fixed stick centres
    private val L3 = px(0.36f * h, 0.68f * h - 0.25f * h); private val R3 = px(0.60f * w, 0.70f * h - 0.25f * h)
    // analog triggers: x centre of the pill, y = fraction of the 0.36h-high pill (0.85 of it is the travel)
    private fun LT(f: Float) = px(0.12f * h, f * 0.85f * 0.36f * h); private fun RT(f: Float) = px(w - 0.12f * h, f * 0.85f * 0.36f * h)
    private val BACK = px(w / 2 - 0.14f * h, top); private val START = px(w / 2 + 0.14f * h, top)

    private lateinit var link: InputLink
    private val active = LinkedHashMap<Int, Pair<Float, Float>>()
    private var downTime = 0L

    private fun ev(action: Int, actionId: Int): MotionEvent {
        val ids = active.keys.toList()
        val props = Array(ids.size) { MotionEvent.PointerProperties().apply { id = ids[it]; toolType = MotionEvent.TOOL_TYPE_FINGER } }
        val coords = Array(ids.size) { MotionEvent.PointerCoords().apply { x = active[ids[it]]!!.first; y = active[ids[it]]!!.second; pressure = 1f; size = 1f } }
        val idx = ids.indexOf(actionId).coerceAtLeast(0)
        val a = if (action == MotionEvent.ACTION_MOVE || action == MotionEvent.ACTION_CANCEL) action else action or (idx shl MotionEvent.ACTION_POINTER_INDEX_SHIFT)
        return MotionEvent.obtain(downTime, SystemClock.uptimeMillis(), a, ids.size, props, coords, 0, 0, 1f, 1f, 0, 0, 0, 0)
    }
    private fun down(id: Int, p: Pair<Float, Float>) {
        if (active.isEmpty()) downTime = SystemClock.uptimeMillis()
        active[id] = p
        link.onTouch(ev(if (active.size == 1) MotionEvent.ACTION_DOWN else MotionEvent.ACTION_POINTER_DOWN, id), wPx, hPx)
    }
    private fun move(id: Int, p: Pair<Float, Float>) { active[id] = p; link.onTouch(ev(MotionEvent.ACTION_MOVE, id), wPx, hPx) }
    private fun up(id: Int) {
        val e = ev(if (active.size == 1) MotionEvent.ACTION_UP else MotionEvent.ACTION_POINTER_UP, id)
        link.onTouch(e, wPx, hPx); active.remove(id)
    }
    private fun cancel() { link.onTouch(ev(MotionEvent.ACTION_CANCEL, active.keys.first()), wPx, hPx); active.clear() }
    private fun releaseAll() { for (id in active.keys.toList()) up(id) }

    private data class Pad(val b: Int, val lt: Int, val rt: Int, val lx: Int, val ly: Int, val rx: Int, val ry: Int)
    private fun pad(): Pad {
        val line = link.takeStats().lines().last() // pad 0x1000 lt 0 rt 0  L 0,0  R 0,0
        val m = Regex("pad 0x([0-9a-f]+) lt (\\d+) rt (\\d+)\\s+L (-?\\d+),(-?\\d+)\\s+R (-?\\d+),(-?\\d+)").find(line)!!.groupValues
        return Pad(m[1].toInt(16), m[2].toInt(), m[3].toInt(), m[4].toInt(), m[5].toInt(), m[6].toInt(), m[7].toInt())
    }

    private val failures = ArrayList<String>()
    private fun check(name: String, ok: Boolean, got: Pad) {
        Log.i("MTTEST", (if (ok) "PASS " else "FAIL ") + name + "  ->  pad 0x%04x lt %d rt %d L %d,%d R %d,%d".format(got.b, got.lt, got.rt, got.lx, got.ly, got.rx, got.ry))
        if (!ok) failures += name
    }

    @Test fun combos() {
        link = InputLink(InetAddress.getLoopbackAddress(), 7777, density, "")
        link.enabled = true

        down(0, A); var p = pad(); check("A alone", p.b == 0x1000, p); releaseAll()
        down(0, A); down(1, B); p = pad(); check("A+B", p.b == 0x3000, p); releaseAll()
        down(0, A); down(1, B); down(2, X); down(3, Y); p = pad(); check("A+B+X+Y (4 fingers)", p.b == 0xF000, p); releaseAll()
        down(0, LT(1f)); down(1, RT(1f)); p = pad(); check("LT+RT full", p.lt == 255 && p.rt == 255 && p.b == 0, p); releaseAll()
        down(0, LT(1f)); down(1, A); down(2, RB); p = pad(); check("LT+A+RB", p.lt == 255 && p.b == (0x1000 or 0x0200), p); releaseAll()
        down(0, UP); down(1, A); down(2, LT(1f)); down(3, RT(1f)); p = pad(); check("Dpad up+A+LT+RT", p.b == (0x0001 or 0x1000) && p.lt == 255 && p.rt == 255, p); releaseAll()

        down(0, lc); move(0, Pair(lc.first + 150f, lc.second)); down(1, A); down(2, B)
        p = pad(); check("left stick right + A+B", p.lx > 20000 && p.ly == 0 && p.b == 0x3000, p); releaseAll()

        down(0, lc); move(0, Pair(lc.first, lc.second - 150f)); down(1, rc); move(1, Pair(rc.first - 150f, rc.second)); down(2, A); down(3, LB)
        p = pad(); check("both sticks + A+LB", p.ly > 20000 && p.rx < -20000 && p.b == (0x1000 or 0x0100), p); releaseAll()

        down(0, A); down(1, X); move(0, B); p = pad(); check("slide finger A->B while X held", p.b == (0x2000 or 0x4000), p); releaseAll()
        down(0, A); down(1, B); up(1); p = pad(); check("release B, A stays", p.b == 0x1000, p); releaseAll()
        down(0, A); down(1, B); up(0); p = pad(); check("release A, B stays", p.b == 0x2000, p); releaseAll()

        down(0, Pair(1250f, 520f)); p = pad(); check("finger on empty video area is ignored", p.b == 0 && p.lx == 0 && p.rx == 0, p); releaseAll()
        down(0, A); down(1, B); cancel(); p = pad(); check("cancel clears everything", p.b == 0 && p.lt == 0, p)

        // 10 fingers on 10 different buttons
        val ten = listOf(A, B, X, Y, UP, DOWN, LEFT, RIGHT, LB, RB)
        ten.forEachIndexed { i, pt -> down(i, pt) }
        p = pad(); check("10 fingers, 10 buttons", p.b == (0x1000 or 0x2000 or 0x4000 or 0x8000 or 0x0001 or 0x0002 or 0x0004 or 0x0008 or 0x0100 or 0x0200), p); releaseAll()

        down(0, BACK); down(1, START); p = pad(); check("Back+Start", p.b == 0x0030, p); releaseAll()

        // ---- the "real gamepad" parts ----
        down(0, L3); p = pad(); check("L3 click", p.b == 0x0040, p); releaseAll()
        down(0, R3); p = pad(); check("R3 click", p.b == 0x0080, p); releaseAll()
        down(0, L3); down(1, R3); p = pad(); check("L3+R3", p.b == 0x00C0, p); releaseAll()
        down(0, GUIDE); p = pad(); check("Guide", p.b == 0x0400, p); releaseAll()
        down(0, lc); move(0, Pair(lc.first + 150f, lc.second)); down(1, L3); p = pad(); check("steer left stick while clicking L3 (other finger)", p.lx > 20000 && p.b == 0x0040, p); releaseAll()

        down(0, LT(0.5f)); p = pad(); check("LT half pull ~128", p.lt in 120..136 && p.rt == 0, p)
        move(0, LT(0.25f)); p = pad(); check("LT slide up to quarter ~64", p.lt in 58..70, p)
        move(0, LT(1f)); p = pad(); check("LT slide down to full 255", p.lt == 255, p); releaseAll()
        down(0, LT(0.3f)); down(1, RT(0.8f)); p = pad(); check("LT 30% + RT 80% at once", p.lt in 70..84 && p.rt in 198..210, p); releaseAll()
        down(0, RT(0.6f)); down(1, lc); move(1, Pair(lc.first, lc.second + 150f)); down(2, A); p = pad()
        check("RT 60% + left stick down + A", p.rt in 150..156 && p.ly < -20000 && p.b == 0x1000, p); releaseAll()

        // fixed sticks: a finger that lands off-centre is already deflected (a floating stick would read 0)
        down(0, Pair(lc.first + 100f, lc.second)); p = pad(); check("stick is fixed: landing 100px right of centre -> deflected", p.lx in 18000..20000, p); releaseAll()
        down(0, Pair(lc.first + 400f, lc.second)); p = pad(); check("finger 2.3 rings away does not grab the stick", p.lx == 0, p); releaseAll()
        down(0, rc); move(0, Pair(rc.first + 500f, rc.second)); p = pad(); check("right stick clamps at full deflection", p.rx == 32767 && p.ry == 0, p); releaseAll()
        p = pad(); check("all released -> neutral", p == Pad(0, 0, 0, 0, 0, 0, 0), p)

        // custom layout: A B X Y group moved up 0.1 of the height and doubled; D-pad hidden; L3 enlarged
        link.setLayout("""{"abxy":[0,-0.1,2,0],"dpad":[0,0,1,1],"l3":[0,0,2,0]}""")
        val ay2 = ay - 0.1f * h; val d2 = d * 2
        down(0, px(ax, ay2 + d2)); p = pad(); check("custom: moved+scaled A hit at new place", p.b == 0x1000, p); releaseAll()
        down(0, Y); p = pad(); check("custom: old Y place is empty now", p.b == 0, p); releaseAll()
        down(0, UP); p = pad(); check("custom: hidden D-pad ignores touch", p.b == 0, p); releaseAll()
        down(0, px(0.36f * h + 0.08f * h, 0.68f * h - 0.25f * h)); p = pad(); check("custom: enlarged L3 reaches farther", p.b == 0x0040, p); releaseAll()
        link.setLayout("{}")
        down(0, UP); p = pad(); check("custom reset: D-pad back", p.b == 0x0001, p); releaseAll()
        link.stop()
        assertTrue("failed: $failures", failures.isEmpty())
    }
}
