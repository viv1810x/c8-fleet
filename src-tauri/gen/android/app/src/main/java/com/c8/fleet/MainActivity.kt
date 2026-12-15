package com.c8.fleet

import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.os.Bundle
import android.provider.Settings
import android.webkit.JavascriptInterface
import android.webkit.WebView
import androidx.activity.enableEdgeToEdge

class MainActivity : TauriActivity() {
  override fun onCreate(savedInstanceState: Bundle?) {
    enableEdgeToEdge()
    super.onCreate(savedInstanceState)
  }

  override fun onWebViewCreate(webView: WebView) {
    webView.addJavascriptInterface(Native(this), "FleetNative")
  }

  class Native(private val c: Context) {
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
    fun mirrorOn(): Boolean = c.getSharedPreferences("fleet_native", Context.MODE_PRIVATE).getBoolean("mirror", true)
  }
}
