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
import android.os.Environment
import java.io.File
import java.io.FileOutputStream
import android.provider.Settings
import android.webkit.JavascriptInterface
import android.webkit.WebView
import androidx.activity.enableEdgeToEdge

class MainActivity : TauriActivity() {
  override fun onStop() {
    super.onStop()
    FleetWidgets.refreshAsync(this)
  }

  override fun onCreate(savedInstanceState: Bundle?) {
    enableEdgeToEdge()
    super.onCreate(savedInstanceState)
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

    private var saveFile: File? = null

    // Files from a machine are written into Downloads/Fleet, in pieces.
    @JavascriptInterface
    fun saveBegin(name: String): Boolean {
      return try {
        try { saveOut?.close() } catch (e: Exception) {}
        saveOut = null; saveUri = null; saveFile = null
        val safe = name.replace('/', '_').replace('\\', '_').replace("\u0000", "").ifEmpty { "download" }
        saveName = safe
        if (Build.VERSION.SDK_INT >= 29) {
          val v = ContentValues().apply {
            put(MediaStore.Downloads.DISPLAY_NAME, safe)
            put(MediaStore.Downloads.RELATIVE_PATH, "Download/Fleet")
            put(MediaStore.Downloads.IS_PENDING, 1)
          }
          val uri = c.contentResolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, v) ?: return false
          saveUri = uri
          saveOut = c.contentResolver.openOutputStream(uri)
        } else {
          // Android 9 and older have no shared Downloads collection an app may write to without asking for
          // storage access, so the file goes into Fleet's own Download folder (visible in a file manager).
          val dir = File(c.getExternalFilesDir(Environment.DIRECTORY_DOWNLOADS) ?: c.filesDir, "Fleet")
          dir.mkdirs()
          val f = File(dir, safe)
          saveFile = f
          saveOut = FileOutputStream(f)
        }
        saveOut != null
      } catch (e: Throwable) { false }
    }

    @JavascriptInterface
    fun saveChunk(b64: String): Boolean {
      return try { saveOut?.write(Base64.decode(b64, Base64.DEFAULT)); saveOut != null } catch (e: Throwable) { false }
    }

    @JavascriptInterface
    fun saveEnd(ok: Boolean): String {
      try { saveOut?.close() } catch (e: Exception) {}
      saveOut = null
      val f = saveFile
      if (f != null) {
        saveFile = null
        if (!ok) { try { f.delete() } catch (e: Exception) {}; return "" }
        return f.absolutePath
      }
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
      try {
        c.startActivity(Intent(Settings.ACTION_NOTIFICATION_LISTENER_SETTINGS).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
      } catch (e: Exception) {
        try { c.startActivity(Intent(Settings.ACTION_SETTINGS).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)) } catch (x: Exception) {}
      }
    }

    @JavascriptInterface
    fun setMirror(on: Boolean) {
      c.getSharedPreferences("fleet_native", Context.MODE_PRIVATE).edit().putBoolean("mirror", on).apply()
    }

    @JavascriptInterface
    fun deviceName(): String = (Build.MODEL ?: "Phone").trim()

    @JavascriptInterface
    fun linkActive(): Boolean = LinkService.active

    // keeps the phone connected to the computer in the background (music, volume, find my phone)
    @JavascriptInterface
    fun linkStart() {
      try { c.startForegroundService(Intent(c, LinkService::class.java)) } catch (e: Exception) {}
    }

    @JavascriptInterface
    fun linkStop() {
      // only if it is running: starting a service just to stop it is not allowed while the app is in the background
      if (!LinkService.active) return
      try { c.stopService(Intent(c, LinkService::class.java)) } catch (e: Exception) {}
    }

    @JavascriptInterface
    fun filesPath(): String = c.filesDir.absolutePath

    @JavascriptInterface
    fun mirrorOn(): Boolean = c.getSharedPreferences("fleet_native", Context.MODE_PRIVATE).getBoolean("mirror", true)
  }
}
