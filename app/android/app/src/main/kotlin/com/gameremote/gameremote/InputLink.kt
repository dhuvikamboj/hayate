package com.gameremote.gameremote

import android.view.MotionEvent
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetAddress
import java.net.SocketTimeoutException
import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlin.math.hypot
import kotlin.math.roundToInt

/**
 * Touch -> INPUT packet entirely in Kotlin: called from Activity.dispatchTouchEvent (before Flutter sees the
 * event) and sends on the UI thread right away, so the Dart thread's occasional stalls can't delay input.
 * Flutter still gets every event and draws the pad from its own copy. Same wire format, heartbeat and stats as
 * lib/link.dart; the layout below MUST match Layout in lib/main.dart (same formulas, logical pixels).
 */
class InputLink(private val host: InetAddress, private val port: Int, private val density: Float, code: String) {
    private class Btn(val mask: Int, val x: Float, val y: Float, val r: Float)
    private class Touch(var btn: Btn?, val stick: Int, val ox: Float, val oy: Float, val trig: Int = -1) { var x = ox; var y = oy } // stick: ring centre is (ox, oy); trig: 0 LT, 1 RT

    private companion object {
    }

    private val sock = DatagramSocket().apply { soTimeout = 200 } // not connect()ed: a multi-homed host may answer from another IP; packets are authenticated anyway
    val auth = Auth(code, "input") { runCatching { sock.send(DatagramPacket(it, it.size, host, port)) } }
    private val lock = Object()
    @Volatile private var running = true
    private var seq = (System.currentTimeMillis() and 0x3fffffff).toInt()
    private var lastSendUs = 0L

    // Pad state (XInput layout), and the touch that produced it.
    private var buttons = 0; private var lx = 0; private var ly = 0; private var rx = 0; private var ry = 0
    private var lt = 0; private var rt = 0; private var touchUs = 0L

    // User settings (menu). stickScale: thumb travel as a fraction of the drawn ring radius; deadzone: 0..0.4 of travel.
    @Volatile var deadzone = 0f
    @Volatile var stickScale = 1f
    @Volatile var rumbleOn = true // Settings: Game rumble
    @Volatile var rumbleScale = 1f // Settings: Rumble strength, 0.1..1
    @Volatile var onRumble: ((Int, Int) -> Unit)? = null // large, small motor 0..255 each, after the strength setting (host type 19)
    @Volatile var led = -1 // player slot 0..3 of the host's virtual pad (host type 20), -1 = not known
    @Volatile var enabled = true // false while the in-game menu is open: touches must not reach the pad under it

    // Gyro aiming adds to the right stick. mode 0 off, 1 always, 2 only while LT is held. sens 1 = full stick at 120 deg/s.
    @Volatile var gyroMode = 0
    @Volatile var gyroSens = 1f
    @Volatile private var gx = 0
    @Volatile private var gy = 0

    /** Sensor thread: [yaw] right-positive and [pitch] up-positive, rad/s, already mapped for the screen rotation. */
    fun onGyro(yaw: Float, pitch: Float) {
        if (gyroMode == 0 || !enabled || (gyroMode == 2 && lt == 0)) { gx = 0; gy = 0; return }
        val full = Math.toRadians(120.0).toFloat() / gyroSens
        fun f(w: Float) = if (kotlin.math.abs(w) < 0.02f) 0 else (w / full * 32767).roundToInt().coerceIn(-32767, 32767) // 0.02 rad/s: sensor noise
        gx = f(yaw); gy = f(pitch)
    }

    // Layout, rebuilt when the window size changes.
    private var lw = 0f; private var lh = 0f
    private var btns = emptyList<Btn>()
    private var stickRs = floatArrayOf(0f, 0f) // ring radius per stick (before stickScale)
    private var stickOn = booleanArrayOf(true, true)
    private var custom = HashMap<String, FloatArray>() // user layout: group -> dx, dy, scale, hidden (same as lib/settings.dart)
    private var trigL = floatArrayOf(); private var trigR = floatArrayOf() // l, t, r, b: analog triggers
    private var lcx = 0f; private var lcy = 0f; private var rcx = 0f; private var rcy = 0f // fixed stick centres
    private val touches = HashMap<Int, Touch>()

    // Stats (under lock).
    private val rtts = ArrayList<Long>()
    private var sent = 0
    private var injectNs = 0L
    private val touchToSend = ArrayList<Long>()

    init {
        Thread({ while (running) { if (nowUs() - lastSendUs >= 3500) send(); Thread.sleep(4) } }, "input-heartbeat")
            .apply { isDaemon = true; start() }
        Thread(::echoLoop, "input-echo").apply { isDaemon = true; start() }
    }

    private fun nowUs() = System.nanoTime() / 1000 // CLOCK_MONOTONIC, same as Dart's Timeline.now

    /** Settings: the user's layout as JSON {"group":[dx,dy,scale,hidden]}; rebuilt on the next touch. */
    fun setLayout(json: String) {
        val m = HashMap<String, FloatArray>()
        runCatching {
            val o = org.json.JSONObject(json)
            for (k in o.keys()) { val a = o.getJSONArray(k); m[k] = FloatArray(4) { a.getDouble(it).toFloat() } }
        }
        custom = m; lw = 0f
    }

    private fun layout(w: Float, h: Float) {
        if (w == lw && h == lh) return
        lw = w; lh = h
        fun cu(g: String) = custom[g] ?: floatArrayOf(0f, 0f, 1f, 0f)
        fun on(g: String) = cu(g)[3] == 0f
        // one button of group g (anchor ax,ay): moved by the group's offset and scaled about the anchor, like Layout in lib/main.dart
        fun btn(g: String, mask: Int, ax: Float, ay: Float, x: Float, y: Float, r: Float): Btn? {
            val c = cu(g); if (c[3] != 0f) return null
            return Btn(mask, ax + c[0] * w + (x - ax) * c[2], ay + c[1] * h + (y - ay) * c[2], r * c[2])
        }
        fun one(g: String, mask: Int, x: Float, y: Float, r: Float) = btn(g, mask, x, y, x, y, r)
        fun trig(g: String, l: Float, t: Float, r: Float, b: Float): FloatArray {
            val c = cu(g); if (c[3] != 0f) return floatArrayOf(0f, 0f, 0f, 0f)
            val cx = (l + r) / 2 + c[0] * w; val cy = (t + b) / 2 + c[1] * h; val hw = (r - l) / 2 * c[2]; val hh = (b - t) / 2 * c[2]
            return floatArrayOf(cx - hw, cy - hh, cx + hw, cy + hh)
        }
        val ls = cu("ls"); val rs = cu("rs")
        stickRs = floatArrayOf(0.16f * h * ls[2], 0.16f * h * rs[2])
        stickOn = booleanArrayOf(on("ls"), on("rs"))
        lcx = 0.36f * h + ls[0] * w; lcy = 0.68f * h + ls[1] * h; rcx = 0.60f * w + rs[0] * w; rcy = 0.70f * h + rs[1] * h
        val ax = w - 0.28f * h; val ay = 0.62f * h; val d = 0.16f * h; val br = 0.085f * h
        val px = 0.38f * w; val py = 0.70f * h; val dd = 0.12f * h; val dr = 0.065f * h
        val top = 0.12f * h
        btns = listOfNotNull(
            btn("abxy", 0x8000, ax, ay, ax, ay - d, br), btn("abxy", 0x1000, ax, ay, ax, ay + d, br),
            btn("abxy", 0x4000, ax, ay, ax - d, ay, br), btn("abxy", 0x2000, ax, ay, ax + d, ay, br),
            btn("dpad", 0x0001, px, py, px, py - dd, dr), btn("dpad", 0x0002, px, py, px, py + dd, dr),
            btn("dpad", 0x0004, px, py, px - dd, py, dr), btn("dpad", 0x0008, px, py, px + dd, py, dr),
            one("lb", 0x0100, 0.36f * h, top, 0.09f * h), one("rb", 0x0200, w - 0.36f * h, top, 0.09f * h),
            one("back", 0x0020, w / 2 - 0.14f * h, top, 0.06f * h), one("start", 0x0010, w / 2 + 0.14f * h, top, 0.06f * h),
            one("guide", 0x0400, w / 2, 0.30f * h, 0.05f * h),
            one("l3", 0x0040, 0.36f * h, 0.68f * h - 0.25f * h, 0.045f * h), one("r3", 0x0080, 0.60f * w, 0.70f * h - 0.25f * h, 0.045f * h),
        )
        trigL = trig("lt", 0.03f * h, 0f, 0.21f * h, 0.36f * h)
        trigR = trig("rt", w - 0.21f * h, 0f, w - 0.03f * h, 0.36f * h)
    }

    /** 0..255; the bottom 15% of the trigger is full pull. Same formula as Layout.trigValue in lib/main.dart. */
    private fun trigValue(z: FloatArray, y: Float) = (((y - z[1]) / ((z[3] - z[1]) * 0.85f)).coerceIn(0f, 1f) * 255).roundToInt()

    /** 0 left, 1 right, -1 none: a touch may start up to 1.5 rings from a stick's centre. */
    private fun stickAt(x: Float, y: Float): Int {
        return when {
            stickOn[0] && hypot(x - lcx, y - lcy) <= stickRs[0] * stickScale * 1.5f -> 0
            stickOn[1] && hypot(x - rcx, y - rcy) <= stickRs[1] * stickScale * 1.5f -> 1
            else -> -1
        }
    }

    private fun hit(x: Float, y: Float) = btns.firstOrNull { hypot(x - it.x, y - it.y) <= it.r * 1.15f }
    private fun inside(z: FloatArray, x: Float, y: Float) = x >= z[0] && x < z[2] && y >= z[1] && y < z[3]

    /** UI thread. [wPx]/[hPx]: the window (= Flutter view) size in pixels. */
    fun onTouch(ev: MotionEvent, wPx: Int, hPx: Int) {
        layout(wPx / density, hPx / density)
        if (!enabled) { if (touches.isNotEmpty()) { touches.clear(); update(ev) }; return }
        val i = ev.actionIndex
        when (ev.actionMasked) {
            MotionEvent.ACTION_DOWN, MotionEvent.ACTION_POINTER_DOWN -> {
                val x = ev.getX(i) / density; val y = ev.getY(i) / density
                val b = hit(x, y)
                val st = if (b == null && !inside(trigL, x, y) && !inside(trigR, x, y)) stickAt(x, y) else -1
                val t = when {
                    b != null -> Touch(b, -1, x, y)
                    inside(trigL, x, y) -> Touch(null, -1, x, y, 0)
                    inside(trigR, x, y) -> Touch(null, -1, x, y, 1)
                    st == 0 -> Touch(null, 0, lcx, lcy) // fixed sticks: the ring does not move
                    st == 1 -> Touch(null, 1, rcx, rcy)
                    else -> null
                }
                if (t != null) { t.x = x; t.y = y; touches[ev.getPointerId(i)] = t } // a stick's ring is fixed, but the finger starts where it landed
            }
            MotionEvent.ACTION_MOVE -> for (k in 0 until ev.pointerCount) {
                val t = touches[ev.getPointerId(k)] ?: continue
                t.x = ev.getX(k) / density; t.y = ev.getY(k) / density
                if (t.stick < 0 && t.trig < 0) t.btn = hit(t.x, t.y) // slide between buttons
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_POINTER_UP -> touches.remove(ev.getPointerId(i))
            MotionEvent.ACTION_CANCEL -> touches.clear()
        }
        update(ev)
    }

    private fun update(ev: MotionEvent) {
        var b = 0; var nlx = 0; var nly = 0; var nrx = 0; var nry = 0; var nlt = 0; var nrt = 0
        for (t in touches.values) {
            b = b or (t.btn?.mask ?: 0)
            if (t.trig == 0) nlt = maxOf(nlt, trigValue(trigL, t.y)) else if (t.trig == 1) nrt = maxOf(nrt, trigValue(trigR, t.y))
            if (t.stick >= 0) {
                val sr = stickRs[t.stick] * stickScale
                var vx = (t.x - t.ox) / sr; var vy = (t.y - t.oy) / sr
                val dist = hypot(vx, vy)
                if (dist > 1) { vx /= dist; vy /= dist }
                val dz = deadzone
                val d = hypot(vx, vy)
                if (dz > 0f && d > 0f) { // radial dead zone, rescaled so full deflection is still 1.0
                    val f = (if (d <= dz) 0f else (d - dz) / (1 - dz)) / d
                    vx *= f; vy *= f
                }
                val x = (vx * 32767).roundToInt(); val y = (-vy * 32767).roundToInt()
                if (t.stick == 0) { nlx = x; nly = y } else { nrx = x; nry = y }
            }
        }
        synchronized(lock) {
            if (b == buttons && nlx == lx && nly == ly && nrx == rx && nry == ry && nlt == lt && nrt == rt) return
            buttons = b; lx = nlx; ly = nly; rx = nrx; ry = nry; lt = nlt; rt = nrt
            touchUs = (if (android.os.Build.VERSION.SDK_INT >= 34) ev.eventTimeNanos else ev.eventTime * 1_000_000) / 1000
        }
        send(fromTouch = true)
    }

    private fun send(fromTouch: Boolean = false) {
        val pkt = synchronized(lock) {
            val now = nowUs()
            seq++
            lastSendUs = now
            sent++
            if (fromTouch) (now - touchUs).let { if (it in 0..500_000) touchToSend += it }
            ByteBuffer.allocate(36).order(ByteOrder.LITTLE_ENDIAN)
                .put(1).put(1).putShort(buttons.toShort()).putInt(seq).putLong(now).putLong(touchUs)
                .putShort(lx.toShort()).putShort(ly.toShort()).putShort((rx + gx).coerceIn(-32767, 32767).toShort()).putShort((ry + gy).coerceIn(-32767, 32767).toShort())
                .put(lt.toByte()).put(rt.toByte()).putShort(0).array()
        }
        auth.seal(pkt)?.let { runCatching { sock.send(DatagramPacket(it, it.size, host, port)) } }
    }

    private fun echoLoop() {
        val buf = ByteArray(96)
        val plain = ByteArray(96)
        val p = DatagramPacket(buf, buf.size)
        while (running) {
            // A connected UDP socket throws PortUnreachableException after an ICMP error (host not up yet): keep going.
            try { sock.receive(p) } catch (_: SocketTimeoutException) { continue } catch (_: Exception) { if (!running) break else continue }
            val n = auth.open(buf, p.length, plain)
            if (n == 4 && plain[0].toInt() == 19) { // RUMBLE [19, 1, large, small]
                if (rumbleOn) {
                    fun scaled(v: Int) = if (v == 0) 0 else (v * rumbleScale).roundToInt().coerceIn(1, 255)
                    onRumble?.invoke(scaled(plain[2].toInt() and 0xff), scaled(plain[3].toInt() and 0xff))
                }
                continue
            }
            if (n == 3 && plain[0].toInt() == 20) { led = plain[2].toInt() and 0xff; continue } // LED [20, 1, slot]
            if (n != 28 || plain[0].toInt() != 2) continue
            val b = ByteBuffer.wrap(plain).order(ByteOrder.LITTLE_ENDIAN)
            synchronized(lock) { rtts += nowUs() - b.getLong(8); injectNs = b.getInt(24).toLong() and 0xffffffffL }
        }
    }

    fun stop() { running = false; sock.close() }

    /** Same line as Link.takeStats in Dart, marked "(kotlin)". */
    fun takeStats(): String = synchronized(lock) {
        fun ms(us: Long) = "%.1f".format(us / 1000.0)
        val r = rtts.sorted()
        fun pct(p: Double) = if (r.isEmpty()) "-" else ms(r[((r.size - 1) * p).roundToInt()])
        val loss = if (sent == 0) 0.0 else 100.0 * (1 - r.size.toDouble() / sent)
        val t = touchToSend.sorted()
        val touch = if (t.isEmpty()) "-" else "${ms(t[(t.size - 1) / 2])}/${ms(t[((t.size - 1) * .99).roundToInt()])} (${t.size})"
        val line = "RTT p50 ${pct(.5)}  p99 ${pct(.99)}  max ${pct(1.0)} ms   loss ${"%.1f".format(loss.coerceIn(0.0, 100.0))}%   " +
            "${sent * 2} pkt/s   inject ${injectNs / 1000} µs   touch→send p50/p99 $touch ms (kotlin)"
        rtts.clear(); sent = 0; touchToSend.clear()
        line + "\npad 0x%04x lt $lt rt $rt  L $lx,$ly  R $rx,$ry".format(buttons)
    }
}
