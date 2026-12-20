package com.c8.fleet

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.media.AudioAttributes
import android.media.AudioManager
import android.media.MediaMetadata
import android.media.Ringtone
import android.media.RingtoneManager
import android.media.session.MediaController
import android.media.session.MediaSessionManager
import android.media.session.PlaybackState
import android.os.BatteryManager
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.os.IBinder
import android.os.Looper
import android.os.SystemClock
import android.util.Log
import android.view.KeyEvent
import org.json.JSONObject
import java.io.DataInputStream
import java.io.DataOutputStream
import java.io.File
import java.net.Socket

/**
 * Keeps this phone connected to the paired computer in the background. The computer can then see the battery and what
 * is playing, show this phone's notifications (if that is turned on), and can press play / next / volume or make the
 * phone ring. The app's Rust side holds the encrypted link;
 * this service talks to it over a private loopback socket, proving who it is with a token only this app can read.
 */
class LinkService : Service() {
  companion object {
    @Volatile var active = false
    @Volatile private var instance: LinkService? = null
    private const val CHANNEL = "fleet_link"
    private const val PORT = 47805

    /** Sends something to the computer over the encrypted link, if the link is up. Safe from any thread. */
    fun post(name: String, d: JSONObject): Boolean {
      val s = instance ?: return false
      val h = s.h ?: return false
      if (s.out == null) return false
      return h.post { s.event(name, d) }
    }
  }

  private var thread: HandlerThread? = null
  @Volatile private var h: Handler? = null
  private val main = Handler(Looper.getMainLooper())
  @Volatile private var sock: Socket? = null
  @Volatile private var out: DataOutputStream? = null
  @Volatile private var stopped = false
  private var ring: Ringtone? = null
  private var lastState = ""
  private val ticker = Runnable { tick() }

  override fun onBind(i: Intent?): IBinder? = null

  override fun onStartCommand(i: Intent?, flags: Int, startId: Int): Int {
    // restarted by Android after the app was killed: the app's side of the link is gone, so wait for the app to be opened again
    if (i == null || i.action == "stop") { stopSelf(); return START_NOT_STICKY }
    startFg()
    if (active) return START_STICKY
    active = true
    instance = this
    // two threads: one waits on the socket for the computer's requests, the other (a looper) sends the phone's
    // state every few seconds. They must be separate, or the waiting one would hold up the timer for ever.
    thread = HandlerThread("fleet-link").also { it.start() }
    h = Handler(thread!!.looper)
    Thread({ connectLoop() }, "fleet-link-io").start()
    return START_STICKY
  }

  private fun startFg() {
    val nm = getSystemService(NotificationManager::class.java)
    nm.createNotificationChannel(NotificationChannel(CHANNEL, "Connected to your computer", NotificationManager.IMPORTANCE_MIN))
    val stop = PendingIntent.getService(this, 1, Intent(this, LinkService::class.java).setAction("stop"), PendingIntent.FLAG_IMMUTABLE)
    val open = PendingIntent.getActivity(this, 3, Intent(this, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE)
    val n = Notification.Builder(this, CHANNEL)
      .setContentTitle("Fleet is connected to your computer")
      .setContentText("It can control music and volume, and find this phone")
      .setSmallIcon(R.drawable.ic_stat_fleet)
      .setOngoing(true)
      .setContentIntent(open)
      .addAction(Notification.Action.Builder(null, "Turn off", stop).build())
      .build()
    if (Build.VERSION.SDK_INT >= 34) startForeground(43, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE) else startForeground(43, n)
  }

  // the app's Rust side opens the loopback socket once it is ready; keep trying, and reconnect if it restarts
  private fun connectLoop() {
    while (!stopped) {
      var s: Socket? = null
      try {
        val tokenFile = File(filesDir, "share.token")
        val tok = if (tokenFile.exists()) tokenFile.readText() else ""
        if (tok.isNotEmpty()) {
          s = Socket("127.0.0.1", PORT)
          s.tcpNoDelay = true
          s.getOutputStream().apply { write(tok.toByteArray()); flush() }
        }
      } catch (e: Exception) { try { s?.close() } catch (x: Exception) {}; s = null }
      if (s == null) { SystemClock.sleep(1500); continue }
      sock = s
      out = DataOutputStream(s.getOutputStream().buffered(1 shl 14))
      h?.post { lastState = ""; tick() }
      readCommands(DataInputStream(s.getInputStream().buffered()))
      out = null
      h?.removeCallbacksAndMessages(null)
      try { s.close() } catch (e: Exception) {}
      sock = null
      SystemClock.sleep(1000)
    }
  }

  private fun event(name: String, d: JSONObject) {
    try {
      val b = JSONObject().put("n", name).put("d", d).toString().toByteArray()
      synchronized(this) { val o = out ?: return; o.writeByte(2); o.writeInt(b.size); o.write(b); o.flush() }
    } catch (e: Exception) { try { sock?.close() } catch (x: Exception) {} }
  }

  private fun controllers(): List<MediaController> = try {
    getSystemService(MediaSessionManager::class.java).getActiveSessions(ComponentName(this, NotifService::class.java))
  } catch (e: Exception) { emptyList() } // needs Notification access

  private fun nowPlaying(): JSONObject? {
    val cs = controllers()
    val c = cs.firstOrNull { it.playbackState?.state == PlaybackState.STATE_PLAYING } ?: cs.firstOrNull() ?: return null
    val md = c.metadata
    val title = md?.getString(MediaMetadata.METADATA_KEY_TITLE) ?: ""
    val artist = md?.getString(MediaMetadata.METADATA_KEY_ARTIST) ?: md?.getString(MediaMetadata.METADATA_KEY_ALBUM_ARTIST) ?: ""
    val app = try { packageManager.getApplicationLabel(packageManager.getApplicationInfo(c.packageName, 0)).toString() } catch (e: Exception) { c.packageName }
    if (title.isEmpty() && artist.isEmpty()) return null
    return JSONObject().put("title", title).put("artist", artist).put("app", app).put("playing", c.playbackState?.state == PlaybackState.STATE_PLAYING)
  }

  // every few seconds (and only when something changed): battery, volume, what is playing
  private fun tick() {
    if (stopped || out == null) return
    h?.removeCallbacks(ticker) // never more than one timer running
    try {
      val bm = getSystemService(BatteryManager::class.java)
      val am = getSystemService(AudioManager::class.java)
      val max = am.getStreamMaxVolume(AudioManager.STREAM_MUSIC).coerceAtLeast(1)
      val st = JSONObject()
        .put("model", (Build.MODEL ?: "Phone").trim())
        .put("battery", bm.getIntProperty(BatteryManager.BATTERY_PROPERTY_CAPACITY))
        .put("charging", bm.isCharging)
        .put("volume", am.getStreamVolume(AudioManager.STREAM_MUSIC) * 100 / max)
        .put("ringing", ring?.isPlaying == true)
      nowPlaying()?.let { st.put("media", it) }
      val s = st.toString()
      if (s != lastState) { lastState = s; event("state", st) } else event("ping", JSONObject())
    } catch (e: Exception) { Log.e("FleetLink", "tick", e) }
    h?.postDelayed(ticker, 3000)
  }

  private fun readCommands(inp: DataInputStream) {
    try {
      while (!stopped) {
        val n = inp.readInt()
        if (n <= 0 || n > 1 shl 20) break
        val b = ByteArray(n); inp.readFully(b)
        val j = try { JSONObject(String(b)) } catch (e: Exception) { continue }
        main.post { act(j.optString("m"), j.optJSONObject("p") ?: JSONObject()) }
      }
    } catch (e: Exception) {}
  }

  private fun key(code: Int) {
    val am = getSystemService(AudioManager::class.java)
    am.dispatchMediaKeyEvent(KeyEvent(KeyEvent.ACTION_DOWN, code)); am.dispatchMediaKeyEvent(KeyEvent(KeyEvent.ACTION_UP, code))
  }

  private fun act(m: String, p: JSONObject) {
    when (m) {
      "media" -> {
        val c = controllers().let { l -> l.firstOrNull { it.playbackState?.state == PlaybackState.STATE_PLAYING } ?: l.firstOrNull() }
        val cmd = p.optString("cmd")
        if (c != null) {
          val t = c.transportControls
          when (cmd) { "next" -> t.skipToNext(); "previous" -> t.skipToPrevious(); "play" -> t.play(); "pause" -> t.pause()
            else -> if (c.playbackState?.state == PlaybackState.STATE_PLAYING) t.pause() else t.play() }
        } else key(when (cmd) { "next" -> KeyEvent.KEYCODE_MEDIA_NEXT; "previous" -> KeyEvent.KEYCODE_MEDIA_PREVIOUS; else -> KeyEvent.KEYCODE_MEDIA_PLAY_PAUSE })
        h?.postDelayed({ lastState = ""; tick() }, 600)
      }
      "vol" -> {
        val am = getSystemService(AudioManager::class.java)
        if (p.has("level")) {
          val max = am.getStreamMaxVolume(AudioManager.STREAM_MUSIC)
          am.setStreamVolume(AudioManager.STREAM_MUSIC, (p.optInt("level") * max / 100).coerceIn(0, max), 0)
        } else {
          val d = when (p.optString("dir")) { "up" -> AudioManager.ADJUST_RAISE; "down" -> AudioManager.ADJUST_LOWER; else -> AudioManager.ADJUST_TOGGLE_MUTE }
          am.adjustStreamVolume(AudioManager.STREAM_MUSIC, d, 0)
        }
        h?.postDelayed({ lastState = ""; tick() }, 300)
      }
      "find" -> if (p.optBoolean("on", true)) startRing() else stopRing()
    }
  }

  // "Find my phone": rings at full volume (even if the phone is on silent) until stopped
  private fun startRing() {
    try {
      stopRing()
      val am = getSystemService(AudioManager::class.java)
      am.setStreamVolume(AudioManager.STREAM_ALARM, am.getStreamMaxVolume(AudioManager.STREAM_ALARM), 0)
      val r = RingtoneManager.getRingtone(this, RingtoneManager.getDefaultUri(RingtoneManager.TYPE_ALARM) ?: RingtoneManager.getDefaultUri(RingtoneManager.TYPE_RINGTONE))
      r.audioAttributes = AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_ALARM).setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION).build()
      r.isLooping = true
      r.play(); ring = r
      main.postDelayed({ stopRing() }, 120000)
    } catch (e: Exception) { Log.e("FleetLink", "ring", e) }
    h?.postDelayed({ lastState = ""; tick() }, 300)
  }

  private fun stopRing() { try { ring?.stop() } catch (e: Exception) {}; ring = null }

  override fun onDestroy() {
    stopped = true
    active = false
    if (instance === this) instance = null
    h?.removeCallbacksAndMessages(null)
    stopRing()
    try { sock?.close() } catch (e: Exception) {}
    thread?.quitSafely()
    super.onDestroy()
  }
}
