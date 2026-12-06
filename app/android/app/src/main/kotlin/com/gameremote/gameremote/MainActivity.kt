package com.gameremote.gameremote

import android.content.Context
import android.graphics.Color
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Bundle
import android.os.StrictMode
import android.os.SystemClock
import android.view.Gravity
import android.view.MotionEvent
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.ViewGroup
import android.view.WindowManager
import android.widget.FrameLayout
import io.flutter.embedding.android.FlutterActivity
import io.flutter.embedding.android.TransparencyMode
import io.flutter.embedding.engine.FlutterEngine
import io.flutter.plugin.common.MethodChannel
import java.net.InetAddress

class MainActivity : FlutterActivity() {
    private var wifiLock: WifiManager.WifiLock? = null

    // Video sits in a SurfaceView *behind* a transparent Flutter view: decoded frames go straight
    // to the system compositor instead of through Flutter's raster thread (saves a frame or more).
    private lateinit var videoView: SurfaceView
    private var receiver: VideoReceiver? = null
    private var input: InputLink? = null // Kotlin touch path (null: Flutter sends input)
    private var videoHost: String? = null
    private var videoPort = 7777
    private var videoPin = ""
    private var lastStatsMs = 0L
    // Touch timing at the first point our code sees an event: kernel event time -> Activity dispatch.
    private val downDispatchUs = ArrayList<Long>()
    private val moveDispatchUs = ArrayList<Long>()

    override fun getTransparencyMode() = TransparencyMode.transparent

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        // InputLink sends UDP on the UI thread on purpose (a handoff to another thread costs a wakeup).
        StrictMode.setThreadPolicy(StrictMode.ThreadPolicy.Builder(StrictMode.getThreadPolicy()).permitNetwork().build())
        videoView = SurfaceView(this)
        val root = findViewById<FrameLayout>(android.R.id.content)
        root.setBackgroundColor(Color.BLACK) // letterbox bars
        root.addView(
            videoView, 0, FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT, Gravity.CENTER))
        videoView.holder.addCallback(object : SurfaceHolder.Callback {
            override fun surfaceCreated(h: SurfaceHolder) = startVideo()
            override fun surfaceChanged(h: SurfaceHolder, f: Int, w: Int, hgt: Int) {}
            override fun surfaceDestroyed(h: SurfaceHolder) = stopVideo()
        })
    }

    override fun configureFlutterEngine(flutterEngine: FlutterEngine) {
        super.configureFlutterEngine(flutterEngine)
        MethodChannel(flutterEngine.dartExecutor.binaryMessenger, "gameremote/video").setMethodCallHandler { call, result ->
            when (call.method) {
                "start" -> {
                    videoHost = call.argument<String>("host")
                    videoPort = call.argument<Int>("port") ?: 7777
                    videoPin = call.argument<String>("pin") ?: ""
                    if (call.argument<Boolean>("kotlinInput") == true && input == null) {
                        input = InputLink(InetAddress.getByName(videoHost), videoPort, resources.displayMetrics.density, videoPin).also { l ->
                            l.onRumble = { large, small -> rumble.set(large, small) }
                        }
                        startGyro()
                    }
                    startVideo()
                    result.success(null)
                }
                "led" -> result.success(input?.led ?: -1)
                "remote" -> { // keyboard and mouse mode: on/off, toolbar click buttons, typed keys and text, the host's answer
                    val d = resources.displayMetrics.density
                    input?.let { l ->
                        call.argument<Boolean>("on")?.let { l.enterRemote(it) }
                        call.argument<Double>("top")?.let { l.reserveTopPx = (it * d).toFloat() }
                        call.argument<Double>("bottom")?.let { l.reserveBottomPx = (it * d).toFloat() }
                        call.argument<Int>("buttons")?.let { l.setButtons(it) }
                        call.argument<Int>("key")?.let { l.sendKey(it, call.argument<Int>("mods") ?: 0) }
                        call.argument<String>("text")?.let { l.sendText(it) }
                        if (call.argument<Boolean>("query") == true) l.queryRemote()
                    }
                    result.success(input?.remoteOn ?: -1)
                }
                "haptic" -> {
                    // Not USAGE_TOUCH (the default for EFFECT_CLICK): Android drops those when the system's "touch feedback" is off.
                    buzz(call.argument<Int>("ms") ?: 40, call.argument<Int>("amp") ?: 255) // a linear motor needs ~40 ms to be felt; 18 ms at 78% played but was not
                    result.success(null)
                }
                "settings" -> {
                    receiver?.configure(
                        call.argument<Int>("maxKbps") ?: 12_000, call.argument<Int>("minKbps") ?: 1_000,
                        call.argument<Boolean>("adaptive") ?: true, call.argument<Boolean>("audio") ?: true, call.argument<Boolean>("video") ?: true, call.argument<Int>("width") ?: 1280)
                    receiver?.tune(
                        call.argument<Boolean>("ltr") ?: true, call.argument<Boolean>("nack") ?: true,
                        call.argument<Int>("giveUpMs") ?: 50, call.argument<Boolean>("lowLatency") ?: true,
                        call.argument<Int>("audioExtraMs") ?: 0)
                    if (call.argument<Boolean>("keepAwake") ?: true) window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                    else window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                    input?.let {
                        call.argument<Double>("deadzone")?.let { v -> it.deadzone = v.toFloat() }
                        call.argument<Double>("stickScale")?.let { v -> it.stickScale = v.toFloat() }
                        call.argument<Boolean>("enabled")?.let { v -> it.enabled = v }
                        call.argument<Int>("gyroMode")?.let { v -> it.gyroMode = v }
                        call.argument<Double>("gyroSens")?.let { v -> it.gyroSens = v.toFloat() }
                        call.argument<Boolean>("rumble")?.let { v -> it.rumbleOn = v }
                        call.argument<String>("padLayout")?.let { v -> it.setLayout(v) }
                        call.argument<Int>("rumbleStrength")?.let { v -> it.rumbleScale = v / 100f }
                    }
                    result.success(null)
                }
                "stop" -> { videoHost = null; rumble.cancel(); stopVideo(); stopGyro(); input?.stop(); input = null; result.success(null) }
                "stats" -> {
                    val now = SystemClock.elapsedRealtime()
                    val window = ((now - lastStatsMs) / 1000.0).coerceAtLeast(0.001)
                    lastStatsMs = now
                    val auths = listOfNotNull(input?.auth?.status, receiver?.auth?.status)
                    val authLine = auths.firstOrNull { it == "wrong code" } ?: auths.firstOrNull { it == "code required" }
                    result.success((authLine?.let { "auth: $it\n" } ?: "") + (input?.let { it.takeStats() + "\n" } ?: "") +
                        (receiver?.takeStats(window) ?: "video: off") + "\n" + touchStats())
                }
                else -> result.notImplemented()
            }
        }
    }

    // Gyro -> InputLink.onGyro. Device axes: x along the short edge, y along the long edge. Held landscape with the top of
    // the phone to the left (ROTATION_90) the screen's up is +x and its right is -y; ROTATION_270 flips both.
    private val gyroListener = object : android.hardware.SensorEventListener {
        override fun onSensorChanged(e: android.hardware.SensorEvent) {
            val flip = if (display?.rotation == android.view.Surface.ROTATION_270) -1f else 1f
            input?.onGyro(e.values[0] * flip, e.values[1] * flip)
        }
        override fun onAccuracyChanged(s: android.hardware.Sensor?, a: Int) {}
    }

    private fun vibrator() = getSystemService(android.content.Context.VIBRATOR_SERVICE) as android.os.Vibrator
    private val rumble = Rumble { vibrator() }

    // Not USAGE_TOUCH (the default for EFFECT_CLICK): Android drops those when the system's "touch feedback" is off.
    private fun buzz(ms: Int, amp: Int) {
        val e = android.os.VibrationEffect.createOneShot(ms.toLong(), amp.coerceIn(1, 255))
        if (Build.VERSION.SDK_INT >= 33) vibrator().vibrate(e, android.os.VibrationAttributes.createForUsage(android.os.VibrationAttributes.USAGE_MEDIA))
        else @Suppress("DEPRECATION") vibrator().vibrate(e, android.media.AudioAttributes.Builder().setUsage(android.media.AudioAttributes.USAGE_GAME).build())
    }

    private fun startGyro() {
        val sm = getSystemService(SENSOR_SERVICE) as android.hardware.SensorManager
        sm.getDefaultSensor(android.hardware.Sensor.TYPE_GYROSCOPE)?.let { sm.registerListener(gyroListener, it, android.hardware.SensorManager.SENSOR_DELAY_GAME) }
    }

    private fun stopGyro() = (getSystemService(SENSOR_SERVICE) as android.hardware.SensorManager).unregisterListener(gyroListener)

    override fun dispatchTouchEvent(ev: MotionEvent): Boolean {
        val now = System.nanoTime()
        val evNs = if (Build.VERSION.SDK_INT >= 34) ev.eventTimeNanos else ev.eventTime * 1_000_000
        val d = (now - evNs) / 1000
        if (d in 0..500_000) when (ev.actionMasked) {
            MotionEvent.ACTION_DOWN, MotionEvent.ACTION_POINTER_DOWN -> downDispatchUs += d
            MotionEvent.ACTION_MOVE -> moveDispatchUs += d
        }
        input?.onTouch(ev, window.decorView.width, window.decorView.height) // before Flutter sees it
        return super.dispatchTouchEvent(ev)
    }

    private fun touchStats(): String {
        fun pcts(l: ArrayList<Long>): String {
            if (l.isEmpty()) return "-"
            val s = l.sorted()
            return "%.1f/%.1f (%d)".format(s[(s.size - 1) / 2] / 1000.0, s[((s.size - 1) * .99).toInt()] / 1000.0, s.size)
        }
        val line = "touch event→dispatch p50/p99 ms: down ${pcts(downDispatchUs)}  move ${pcts(moveDispatchUs)}"
        downDispatchUs.clear(); moveDispatchUs.clear()
        return line
    }

    private fun startVideo() {
        val host = videoHost ?: return
        val surface = videoView.holder.surface
        if (receiver != null || !surface.isValid) return
        receiver = VideoReceiver(InetAddress.getByName(host), videoPort, surface, videoPin) { w, h -> runOnUiThread { fitVideo(w, h) } }
    }

    private fun stopVideo() {
        receiver?.stop()
        receiver = null
    }

    /** Letterbox: keep the stream's aspect ratio inside the screen. */
    private fun fitVideo(w: Int, h: Int) {
        val parent = videoView.parent as ViewGroup
        val (pw, ph) = parent.width to parent.height
        if (pw == 0 || ph == 0) return
        val scale = minOf(pw.toFloat() / w, ph.toFloat() / h)
        videoView.layoutParams = FrameLayout.LayoutParams((w * scale).toInt(), (h * scale).toInt(), Gravity.CENTER)
    }

    // Low-latency WiFi mode (Android 10+): disables WiFi power save and lowers scan
    // interference while the app is in the foreground. Removes the 50-200 ms radio-nap spikes.
    override fun onResume() {
        super.onResume()
        val wm = applicationContext.getSystemService(Context.WIFI_SERVICE) as WifiManager
        @Suppress("DEPRECATION")
        val mode = if (Build.VERSION.SDK_INT >= 29) WifiManager.WIFI_MODE_FULL_LOW_LATENCY
                   else WifiManager.WIFI_MODE_FULL_HIGH_PERF
        wifiLock = wm.createWifiLock(mode, "gameremote").apply {
            setReferenceCounted(false)
            acquire()
        }
    }

    override fun onPause() {
        wifiLock?.release()
        wifiLock = null
        super.onPause()
    }
}
