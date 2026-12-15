package com.c8.fleet

import android.app.Notification
import android.service.notification.NotificationListenerService
import android.service.notification.StatusBarNotification
import org.json.JSONObject
import java.io.File
import java.net.HttpURLConnection
import java.net.URL
import java.util.concurrent.Executors

/** Forwards this phone's notifications to the paired computer (needs Notification access). */
class NotifService : NotificationListenerService() {
    private val pool = Executors.newSingleThreadExecutor()

    override fun onNotificationPosted(sbn: StatusBarNotification) {
        if (sbn.packageName == packageName) return
        if (!getSharedPreferences("fleet_native", MODE_PRIVATE).getBoolean("mirror", true)) return
        val n = sbn.notification
        if (n.flags and Notification.FLAG_GROUP_SUMMARY != 0) return
        if (n.flags and Notification.FLAG_ONGOING_EVENT != 0) return
        if (n.visibility == Notification.VISIBILITY_SECRET) return
        val ex = n.extras
        val title = ex.getCharSequence(Notification.EXTRA_TITLE)?.toString() ?: ""
        val text = (ex.getCharSequence(Notification.EXTRA_BIG_TEXT) ?: ex.getCharSequence(Notification.EXTRA_TEXT))?.toString() ?: ""
        if (title.isEmpty() && text.isEmpty()) return
        val app = try {
            packageManager.getApplicationLabel(packageManager.getApplicationInfo(sbn.packageName, 0)).toString()
        } catch (e: Exception) { sbn.packageName }
        pool.execute { send(app, title, text) }
    }

    private fun findConfig(): File? {
        fun walk(f: File, depth: Int): File? {
            if (depth > 4) return null
            val kids = f.listFiles() ?: return null
            for (k in kids) if (k.isFile && k.name == "desktop.json") return k
            for (k in kids) if (k.isDirectory) walk(k, depth + 1)?.let { return it }
            return null
        }
        return walk(dataDir, 0)
    }

    private fun send(app: String, title: String, text: String) {
        try {
            val cfg = JSONObject(findConfig()?.readText() ?: return)
            val token = cfg.optString("token")
            val port = cfg.optInt("port", 47800)
            val hosts = ArrayList<String>()
            hosts.add(cfg.optString("host"))
            cfg.optJSONArray("hosts")?.let { for (i in 0 until it.length()) hosts.add(it.getString(i)) }
            val body = JSONObject().put("app", app).put("title", title).put("text", text).toString().toByteArray()
            for (h in hosts.distinct().filter { it.isNotEmpty() }) {
                try {
                    val c = URL("http://$h:$port/notify").openConnection() as HttpURLConnection
                    c.connectTimeout = 1500; c.readTimeout = 3000
                    c.requestMethod = "POST"; c.doOutput = true
                    c.setRequestProperty("Authorization", "Bearer $token")
                    c.outputStream.use { it.write(body) }
                    val ok = c.responseCode == 200
                    c.disconnect()
                    if (ok) return
                } catch (e: Exception) { /* try the next address */ }
            }
        } catch (e: Exception) { }
    }
}
