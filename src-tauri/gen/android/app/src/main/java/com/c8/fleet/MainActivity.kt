package com.c8.fleet

import android.content.ComponentName
import android.content.ContentValues
import android.net.Uri
import android.provider.MediaStore
import android.util.Base64
import java.io.OutputStream
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import android.provider.Settings
import android.webkit.JavascriptInterface
import android.webkit.WebView
import androidx.activity.enableEdgeToEdge

class MainActivity : TauriActivity() {
  override fun onStop() {
    super.onStop()
    FleetWidgets.refreshAsync(this)
  }

  // the Android "start recording or casting?" answer arrives here; allowed means start sharing this screen
  @Suppress("DEPRECATION")
  override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
    super.onActivityResult(requestCode, resultCode, data)
    if (requestCode == 9 && resultCode == RESULT_OK && data != null) {
      startForegroundService(Intent(this, ShareService::class.java).putExtra("rc", resultCode).putExtra("data", data))
    }
  }

  override fun onNewIntent(intent: Intent) {
    super.onNewIntent(intent)
    if (intent.action == "fleet.control") openFleetAccess(this)
  }

  override fun onCreate(savedInstanceState: Bundle?) {
    enableEdgeToEdge()
    super.onCreate(savedInstanceState)
    if (intent?.action == "fleet.control") openFleetAccess(this)
    askLocalNetwork()
  }

  // Android 17 blocks connections to machines on the local network until the user allows this.
  private fun askLocalNetwork() {
    if (Build.VERSION.SDK_INT < 37) return
    if (checkSelfPermission(LOCAL_NET) != PackageManager.PERMISSION_GRANTED) {
      requestPermissions(arrayOf(LOCAL_NET), 7)
    }
  }

  companion object {
    const val LOCAL_NET = "android.permission.ACCESS_LOCAL_NETWORK"
  }

  override fun onWebViewCreate(webView: WebView) {
    webView.addJavascriptInterface(Native(this), "FleetNative")
  }

  class Native(private val c: Context) {
    private var saveOut: OutputStream? = null
    private var saveUri: Uri? = null
    private var saveName = ""

    // Files from a machine are written into Downloads/Fleet, in pieces.
    @JavascriptInterface
    fun saveBegin(name: String): Boolean {
      return try {
        val v = ContentValues().apply {
          put(MediaStore.Downloads.DISPLAY_NAME, name)
          put(MediaStore.Downloads.RELATIVE_PATH, "Download/Fleet")
          put(MediaStore.Downloads.IS_PENDING, 1)
        }
        val uri = c.contentResolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, v) ?: return false
        saveUri = uri; saveName = name
        saveOut = c.contentResolver.openOutputStream(uri)
        saveOut != null
      } catch (e: Exception) { false }
    }

    @JavascriptInterface
    fun saveChunk(b64: String): Boolean {
      return try { saveOut?.write(Base64.decode(b64, Base64.DEFAULT)); saveOut != null } catch (e: Exception) { false }
    }

    @JavascriptInterface
    fun saveEnd(ok: Boolean): String {
      try { saveOut?.close() } catch (e: Exception) {}
      saveOut = null
      val u = saveUri ?: return ""
      try {
        if (ok) {
          val v = ContentValues().apply { put(MediaStore.Downloads.IS_PENDING, 0) }
          c.contentResolver.update(u, v, null, null)
        } else c.contentResolver.delete(u, null, null)
      } catch (e: Exception) {}
      saveUri = null
      return if (ok) "Downloads/Fleet/$saveName" else ""
    }

    @JavascriptInterface
    fun localNetOk(): Boolean = Build.VERSION.SDK_INT < 37 || c.checkSelfPermission(LOCAL_NET) == PackageManager.PERMISSION_GRANTED

    @JavascriptInterface
    fun askLocalNet() {
      (c as? MainActivity)?.runOnUiThread { (c as MainActivity).requestPermissions(arrayOf(LOCAL_NET), 7) }
    }

    @JavascriptInterface
    fun notifAccess(): Boolean {
      val flat = Settings.Secure.getString(c.contentResolver, "enabled_notification_listeners") ?: return false
      return flat.contains(ComponentName(c, NotifService::class.java).flattenToString())
    }

    @JavascriptInterface
    fun openNotifSettings() {
      val i = Intent(Settings.ACTION_NOTIFICATION_LISTENER_SETTINGS).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
      c.startActivity(i)
    }

    @JavascriptInterface
    fun setMirror(on: Boolean) {
      c.getSharedPreferences("fleet_native", Context.MODE_PRIVATE).edit().putBoolean("mirror", on).apply()
    }

    @JavascriptInterface
    fun deviceName(): String = (Build.MODEL ?: "Phone").trim()

    @JavascriptInterface
    fun accessOn(): Boolean = FleetAccess.inst != null

    @JavascriptInterface
    fun openAccessSettings() {
      openFleetAccess(c)
    }

    @JavascriptInterface
    fun openAppInfo() {
      c.startActivity(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:" + c.packageName)).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
    }

    @JavascriptInterface
    fun shareActive(): Boolean = ShareService.active

    // asks Android "start recording or casting with Fleet?"; the answer is handled in MainActivity.onActivityResult
    @JavascriptInterface
    fun shareStart() {
      val a = c as? MainActivity ?: return
      a.runOnUiThread {
        val mpm = a.getSystemService(android.media.projection.MediaProjectionManager::class.java)
        @Suppress("DEPRECATION")
        a.startActivityForResult(mpm.createScreenCaptureIntent(), 9)
      }
    }

    @JavascriptInterface
    fun filesPath(): String = c.filesDir.absolutePath

    @JavascriptInterface
    fun shareStop() { c.startService(Intent(c, ShareService::class.java).setAction("stop")) }

    @JavascriptInterface
    fun mirrorOn(): Boolean = c.getSharedPreferences("fleet_native", Context.MODE_PRIVATE).getBoolean("mirror", true)
  }
}
