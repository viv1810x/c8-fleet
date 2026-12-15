package com.c8.fleet

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.graphics.Bitmap
import android.graphics.PixelFormat
import android.hardware.display.DisplayManager
import android.hardware.display.VirtualDisplay
import android.media.AudioManager
import android.media.ImageReader
import android.media.projection.MediaProjection
import android.media.projection.MediaProjectionManager
import android.os.BatteryManager
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.os.IBinder
import android.os.Looper
import android.os.PowerManager
import android.app.KeyguardManager
import android.net.wifi.WifiManager
import android.util.Log
import android.widget.Toast
import android.os.SystemClock
import android.util.DisplayMetrics
import android.view.KeyEvent
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.io.DataInputStream
import java.io.DataOutputStream
import java.io.File
import java.net.Socket

/**
 * Shows this phone's screen on the paired computer. The pictures go to the app's Rust side over a private loopback
 * socket, which sends them to the computer over the encrypted link. Taps, swipes and keys come back the same way.
 */
class ShareService : Service() {
  companion object {
    @Volatile var active = false
    private const val CHANNEL = "fleet_share"
    private const val PORT = 47805
  }

  private var projection: MediaProjection? = null
  private var vd: VirtualDisplay? = null
  private var reader: ImageReader? = null
  private var thread: HandlerThread? = null
  private var h: Handler? = null
  private val main = Handler(Looper.getMainLooper())
  private var sock: Socket? = null
  private var out: DataOutputStream? = null
  @Volatile private var stopped = false
  private var maxw = 720
  private var fps = 10
  private var quality = 55
  private var cw = 0
  private var ch = 0
  private var sw = 1
  private var sh = 1
  private var dpi = 320
  private var lastSend = 0L
  private var scheduled = false
  private var cpuLock: PowerManager.WakeLock? = null
  private var wifiLock: WifiManager.WifiLock? = null

  override fun onBind(i: Intent?): IBinder? = null

  override fun onStartCommand(i: Intent?, flags: Int, startId: Int): Int {
    if (i == null || i.action == "stop") { stopSelf(); return START_NOT_STICKY }
    if (active) return START_NOT_STICKY
    startFg()
    @Suppress("DEPRECATION")
    val data = i.getParcelableExtra<Intent>("data")
    val rc = i.getIntExtra("rc", 0)
    if (data == null) { stopSelf(); return START_NOT_STICKY }
    active = true
    // keep the processor and Wi-Fi awake while sharing, so the computer can still reach this phone with the screen off
    try {
      cpuLock = getSystemService(PowerManager::class.java).newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "fleet:share").also { it.acquire() }
      @Suppress("DEPRECATION")
      wifiLock = (applicationContext.getSystemService(Context.WIFI_SERVICE) as WifiManager).createWifiLock(WifiManager.WIFI_MODE_FULL_HIGH_PERF, "fleet:share").also { it.acquire() }
    } catch (e: Exception) { Log.e("FleetShare", "locks", e) }
    // Android wants the capture permission used right away, so make the projection first
    try {
      val mpm = getSystemService(MediaProjectionManager::class.java)
      projection = mpm.getMediaProjection(rc, data)
    } catch (e: Exception) { fail("Android would not start screen capture: ${e.message}"); return START_NOT_STICKY }
    thread = HandlerThread("fleet-share").also { it.start() }
    h = Handler(thread!!.looper)
    projection!!.registerCallback(object : MediaProjection.Callback() {
      override fun onStop() { note("Android stopped the screen capture"); stopSelf() }
    }, h)
    h!!.post { begin() }
    return START_NOT_STICKY
  }

  private fun startFg() {
    val nm = getSystemService(NotificationManager::class.java)
    nm.createNotificationChannel(NotificationChannel(CHANNEL, "Screen sharing", NotificationManager.IMPORTANCE_LOW))
    val stop = PendingIntent.getService(this, 1, Intent(this, ShareService::class.java).setAction("stop"), PendingIntent.FLAG_IMMUTABLE)
    val n = Notification.Builder(this, CHANNEL)
      .setContentTitle("Showing this screen on your computer")
      .setContentText("Tap Stop to end it")
      .setSmallIcon(applicationInfo.icon)
      .setOngoing(true)
      .addAction(Notification.Action.Builder(null, "Stop", stop).build())
      .build()
    if (Build.VERSION.SDK_INT >= 29) startForeground(41, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION) else startForeground(41, n)
  }

  private fun fail(msg: String) {
    Log.e("FleetShare", msg)
    main.post { Toast.makeText(applicationContext, "Fleet screen sharing: $msg", Toast.LENGTH_LONG).show() }
    stopSelf()
  }

  private fun note(msg: String) { Log.i("FleetShare", msg); try { event("log", JSONObject().put("m", msg)) } catch (e: Exception) {} }

  private fun begin() {
    try {
      // connect to the app's Rust side (it is waiting for us), proving who we are with the token it left in our private folder
      val tokenFile = File(filesDir, "share.token")
      var s: Socket? = null
      val t0 = SystemClock.uptimeMillis()
      while (!stopped && SystemClock.uptimeMillis() - t0 < 30000) {
        try {
          val tok = if (tokenFile.exists()) tokenFile.readText() else ""
          if (tok.isNotEmpty()) {
            s = Socket("127.0.0.1", PORT)
            s.tcpNoDelay = true
            s.getOutputStream().apply { write(tok.toByteArray()); flush() }
            break
          }
        } catch (e: Exception) { s = null }
        Thread.sleep(250)
      }
      if (s == null) { fail("could not reach the Fleet app inside the phone"); return }
      sock = s
      out = DataOutputStream(s.getOutputStream().buffered(1 shl 16))

      startCapture()
      note("Screen capture started")
      Thread { readCommands(DataInputStream(s.getInputStream().buffered())) }.also { it.isDaemon = true }.start()
      tick()
    } catch (e: Exception) {
      fail(e.message ?: e.javaClass.simpleName)
    }
  }

  private fun realSize() {
    val dm = DisplayMetrics()
    @Suppress("DEPRECATION")
    (getSystemService(Context.DISPLAY_SERVICE) as DisplayManager).getDisplay(0).getRealMetrics(dm)
    sw = dm.widthPixels; sh = dm.heightPixels; dpi = dm.densityDpi
  }

  private fun startCapture() {
    realSize()
    val k = minOf(1f, maxw.toFloat() / maxOf(sw, 1))
    cw = maxOf(2, (sw * k).toInt() and 1.inv())
    ch = maxOf(2, (sh * k).toInt() and 1.inv())
    val old = reader
    val r = ImageReader.newInstance(cw, ch, PixelFormat.RGBA_8888, 2)
    r.setOnImageAvailableListener({ pump() }, h)
    reader = r
    if (vd == null) {
      vd = projection!!.createVirtualDisplay("fleet", cw, ch, dpi, DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR, r.surface, null, h)
    } else {
      vd!!.resize(cw, ch, dpi)
      vd!!.surface = r.surface
    }
    try { old?.close() } catch (e: Exception) {}
  }

  private fun pump() {
    if (stopped) return
    val now = SystemClock.uptimeMillis()
    val gap = 1000L / fps
    if (now - lastSend < gap) {
      if (!scheduled) { scheduled = true; h!!.postDelayed({ scheduled = false; pump() }, gap - (now - lastSend)) }
      return
    }
    val r = reader ?: return
    val img = try { r.acquireLatestImage() } catch (e: Exception) { null } ?: return
    try {
      val p = img.planes[0]
      val rowPx = p.rowStride / p.pixelStride
      val bmp = Bitmap.createBitmap(rowPx, img.height, Bitmap.Config.ARGB_8888)
      bmp.copyPixelsFromBuffer(p.buffer)
      val pic = if (rowPx != img.width) Bitmap.createBitmap(bmp, 0, 0, img.width, img.height) else bmp
      val bo = ByteArrayOutputStream(96 * 1024)
      pic.compress(Bitmap.CompressFormat.JPEG, quality, bo)
      val jpeg = bo.toByteArray()
      lastSend = now
      synchronized(this) {
        val o = out ?: return
        o.writeByte(1); o.writeInt(jpeg.size + 4); o.writeShort(img.width); o.writeShort(img.height); o.write(jpeg); o.flush()
      }
    } catch (e: Exception) {
      stopSelf()
    } finally {
      img.close()
    }
  }

  private fun event(name: String, d: JSONObject) {
    try {
      val b = JSONObject().put("n", name).put("d", d).toString().toByteArray()
      synchronized(this) { val o = out ?: return; o.writeByte(2); o.writeInt(b.size); o.write(b); o.flush() }
    } catch (e: Exception) { stopSelf() }
  }

  // every few seconds: is touch control on, what size is the screen, battery. Also follows screen rotation.
  private fun tick() {
    if (stopped) return
    realSize()
    if (kotlin.math.abs(sw.toFloat() / sh - cw.toFloat() / ch) > 0.02f) startCapture()
    val bm = getSystemService(BatteryManager::class.java)
    val pm = getSystemService(PowerManager::class.java)
    event("state", JSONObject()
      .put("access", FleetAccess.inst != null)
      .put("screenOn", pm.isInteractive)
      .put("locked", getSystemService(KeyguardManager::class.java).isKeyguardLocked)
      .put("w", sw).put("h", sh)
      .put("model", Build.MODEL)
      .put("battery", bm.getIntProperty(BatteryManager.BATTERY_PROPERTY_CAPACITY)))
    h?.postDelayed({ tick() }, 4000)
  }

  private fun readCommands(inp: DataInputStream) {
    try {
      while (!stopped) {
        val n = inp.readInt()
        if (n <= 0 || n > 1 shl 20) break
        val b = ByteArray(n); inp.readFully(b)
        val j = JSONObject(String(b))
        main.post { handle(j.optString("m"), j.optJSONObject("p") ?: JSONObject()) }
      }
    } catch (e: Exception) {}
    stopSelf()
  }

  // turns the screen on (a phone with its screen off cannot be touched or seen)
  @Suppress("DEPRECATION")
  private fun wake() {
    try {
      getSystemService(PowerManager::class.java)
        .newWakeLock(PowerManager.SCREEN_BRIGHT_WAKE_LOCK or PowerManager.ACQUIRE_CAUSES_WAKEUP or PowerManager.ON_AFTER_RELEASE, "fleet:wake")
        .acquire(5000)
    } catch (e: Exception) { Log.e("FleetShare", "wake", e) }
  }

  private fun handle(m: String, p: JSONObject) {
    val pm = getSystemService(PowerManager::class.java)
    if (m == "wake") { wake(); return }
    if (m.startsWith("in.") && !pm.isInteractive) {
      // screen is off: wake it first, then do what was asked
      wake()
      main.postDelayed({ act(m, p) }, 700)
      return
    }
    act(m, p)
  }

  private var lastNag = 0L
  private fun nagForControl() {
    val now = SystemClock.uptimeMillis()
    if (now - lastNag < 30000) return
    lastNag = now
    try { event("log", JSONObject().put("m", "Touch control is off on the phone")) } catch (e: Exception) {}
    val nm = getSystemService(NotificationManager::class.java)
    nm.createNotificationChannel(NotificationChannel("fleet_ctl", "Turn on control", NotificationManager.IMPORTANCE_HIGH))
    val open = PendingIntent.getActivity(this, 2, Intent(this, MainActivity::class.java).setAction("fleet.control").addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP), PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
    nm.notify(42, Notification.Builder(this, "fleet_ctl")
      .setContentTitle("Your computer wants to control this phone")
      .setContentText("Tap here, then switch on Fleet to allow it")
      .setSmallIcon(applicationInfo.icon).setAutoCancel(true).setContentIntent(open).build())
    main.post { Toast.makeText(applicationContext, "Turn on touch control for Fleet to let the computer control this phone", Toast.LENGTH_LONG).show() }
  }

  private fun act(m: String, p: JSONObject) {
    val a = FleetAccess.inst
    if (a == null && m.startsWith("in.") && m != "in.none") { nagForControl(); return }
    fun px(k: String) = (p.optDouble(k, 0.5).coerceIn(0.0, 1.0) * sw).toFloat()
    fun py(k: String) = (p.optDouble(k, 0.5).coerceIn(0.0, 1.0) * sh).toFloat()
    when (m) {
      "stop" -> stopSelf()
      "sleep" -> a?.key("lock")
      "quality" -> {
        maxw = p.optInt("maxw", maxw).coerceIn(320, 1440); fps = p.optInt("fps", fps).coerceIn(1, 30); quality = p.optInt("q", quality).coerceIn(20, 95)
        h?.post { startCapture() }
      }
      "in.tap" -> a?.tap(px("x"), py("y"), 45)
      "in.long" -> a?.tap(px("x"), py("y"), 700)
      "in.swipe" -> a?.swipe(px("x1"), py("y1"), px("x2"), py("y2"), p.optLong("ms", 250).coerceIn(30, 3000))
      "in.key" -> a?.key(p.optString("name"))
      "in.text" -> a?.typeText(p.optString("text"))
      "in.bksp" -> a?.backspace()
      "in.enter" -> a?.enter()
      "vol" -> {
        val am = getSystemService(AudioManager::class.java)
        val d = when (p.optString("dir")) { "up" -> AudioManager.ADJUST_RAISE; "down" -> AudioManager.ADJUST_LOWER; else -> AudioManager.ADJUST_TOGGLE_MUTE }
        am.adjustStreamVolume(AudioManager.STREAM_MUSIC, d, AudioManager.FLAG_SHOW_UI)
      }
      "media" -> {
        val code = when (p.optString("cmd")) { "next" -> KeyEvent.KEYCODE_MEDIA_NEXT; "previous" -> KeyEvent.KEYCODE_MEDIA_PREVIOUS; else -> KeyEvent.KEYCODE_MEDIA_PLAY_PAUSE }
        val am = getSystemService(AudioManager::class.java)
        am.dispatchMediaKeyEvent(KeyEvent(KeyEvent.ACTION_DOWN, code)); am.dispatchMediaKeyEvent(KeyEvent(KeyEvent.ACTION_UP, code))
      }
    }
  }

  override fun onDestroy() {
    stopped = true
    active = false
    try { vd?.release() } catch (e: Exception) {}
    try { reader?.close() } catch (e: Exception) {}
    try { projection?.stop() } catch (e: Exception) {}
    try { sock?.close() } catch (e: Exception) {}
    try { cpuLock?.release() } catch (e: Exception) {}
    try { wifiLock?.release() } catch (e: Exception) {}
    thread?.quitSafely()
    super.onDestroy()
  }
}
