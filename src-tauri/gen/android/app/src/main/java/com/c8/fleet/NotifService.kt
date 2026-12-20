package com.c8.fleet

import android.app.Notification
import android.service.notification.NotificationListenerService
import android.service.notification.StatusBarNotification
import org.json.JSONObject

/**
 * Forwards this phone's notifications to the paired computer (needs Notification access, and is off unless the user
 * turns it on in Fleet). They go through the encrypted link LinkService keeps to the computer: nothing is sent while
 * that link is down, and nothing is stored.
 */
class NotifService : NotificationListenerService() {
    private val last = HashMap<String, Int>() // notification -> what we last sent for it, so updates are not repeated

    override fun onNotificationPosted(sbn: StatusBarNotification?) {
        try {
            if (sbn == null || sbn.packageName == packageName) return
            if (!getSharedPreferences("fleet_native", MODE_PRIVATE).getBoolean("mirror", true)) return
            if (!LinkService.active) return
            val n = sbn.notification ?: return
            if (n.flags and Notification.FLAG_GROUP_SUMMARY != 0) return
            if (n.flags and Notification.FLAG_ONGOING_EVENT != 0) return
            if (n.visibility == Notification.VISIBILITY_SECRET) return
            val ex = n.extras ?: return
            val title = ex.getCharSequence(Notification.EXTRA_TITLE)?.toString() ?: ""
            val text = (ex.getCharSequence(Notification.EXTRA_BIG_TEXT) ?: ex.getCharSequence(Notification.EXTRA_TEXT))?.toString() ?: ""
            if (title.isEmpty() && text.isEmpty()) return
            val sig = (title + "\u0000" + text).hashCode()
            synchronized(last) {
                if (last[sbn.key] == sig) return
                if (last.size > 200) last.clear()
                last[sbn.key] = sig
            }
            val app = try {
                packageManager.getApplicationLabel(packageManager.getApplicationInfo(sbn.packageName, 0)).toString()
            } catch (e: Exception) { sbn.packageName }
            LinkService.post("notify", JSONObject().put("app", app).put("title", title.take(200)).put("text", text.take(1000)))
        } catch (e: Exception) { /* a notification we cannot read is simply skipped */ }
    }

    override fun onNotificationRemoved(sbn: StatusBarNotification?) {
        if (sbn != null) synchronized(last) { last.remove(sbn.key) }
    }
}
