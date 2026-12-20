package com.c8.fleet

import android.app.PendingIntent
import android.appwidget.AppWidgetManager
import android.appwidget.AppWidgetProvider
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.graphics.Color
import android.os.Handler
import android.os.Looper
import android.widget.RemoteViews
import android.widget.Toast
import org.json.JSONArray
import java.io.File
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.Socket
import kotlin.concurrent.thread

private data class M(val id: String, val name: String, val host: String, val port: Int, val mac: String, val server: Boolean, var up: Boolean = false)

object FleetWidgets {
    const val ACTION_REFRESH = "com.c8.fleet.WIDGET_REFRESH"
    const val ACTION_WAKE = "com.c8.fleet.WIDGET_WAKE"
    private val ROWS = 5
    private val ids = { p: String, i: Int -> p + i }

    // the app keeps its machine list in its private data folder; where exactly depends on the Android version
    private fun devicesFile(ctx: Context): File? {
        val roots = listOf(ctx.dataDir, ctx.filesDir, File(ctx.dataDir, ctx.packageName))
        roots.map { File(it, "devices.json") }.firstOrNull { it.isFile }?.let { return it }
        fun walk(f: File, depth: Int): File? {
            if (depth > 3) return null
            val kids = f.listFiles() ?: return null
            for (k in kids) if (k.isFile && k.name == "devices.json") return k
            for (k in kids) if (k.isDirectory && k.name != "cache" && k.name != "code_cache" && k.name != "app_webview") walk(k, depth + 1)?.let { return it }
            return null
        }
        return walk(ctx.dataDir, 0)
    }

    private fun load(ctx: Context): List<M> {
        val f = devicesFile(ctx) ?: return emptyList()
        return try {
            val a = JSONArray(f.readText())
            val out = ArrayList<M>()
            for (i in 0 until a.length()) {
                val o = a.getJSONObject(i)
                val agent = o.optString("agentKey", "").isNotEmpty()
                val ssh = o.optBoolean("ssh", false)
                val port = o.optInt("statusPort", 0).takeIf { it > 0 }
                    ?: if (agent) (o.optInt("agentPort", 0).takeIf { it > 0 } ?: 47801)
                    else if (ssh) (o.optInt("sshPort", 22).takeIf { it > 0 } ?: 22) else 80
                val server = o.optString("group", "").let { if (it.isNotEmpty()) it == "server" else o.optString("kind") == "Server" }
                val host = o.optString("host", "")
                if (host.isEmpty()) continue
                out.add(M(o.optString("id"), o.optString("name", "").ifEmpty { host }, host, port, o.optString("mac", ""), server))
            }
            out.sortedBy { it.server }
        } catch (e: Exception) { emptyList() }
    }

    private fun reachable(host: String, port: Int): Boolean = try {
        Socket().use { it.connect(InetSocketAddress(host, port), 1500); true }
    } catch (e: Exception) { false }

    fun wake(mac: String): Boolean = try {
        val b = mac.trim().split(":", "-").map { it.toInt(16).toByte() }.toByteArray()
        require(b.size == 6)
        val pkt = ByteArray(6) { 0xFF.toByte() } + ByteArray(96) { b[it % 6] }
        DatagramSocket().use { s ->
            s.broadcast = true
            for (port in intArrayOf(9, 7)) s.send(DatagramPacket(pkt, pkt.size, InetAddress.getByName("255.255.255.255"), port))
        }
        true
    } catch (e: Exception) { false }

    private fun open(ctx: Context, code: Int): PendingIntent =
        PendingIntent.getActivity(ctx, code, Intent(ctx, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)

    private fun bc(ctx: Context, cls: Class<*>, action: String, code: Int, mac: String? = null): PendingIntent =
        PendingIntent.getBroadcast(ctx, code, Intent(ctx, cls).setAction(action).apply { if (mac != null) putExtra("mac", mac) },
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)

    /** Checks every machine (in parallel) and redraws every Fleet widget. Call off the main thread. */
    fun update(ctx: Context) {
        val mgr = AppWidgetManager.getInstance(ctx)
        val listIds = mgr.getAppWidgetIds(ComponentName(ctx, FleetListWidget::class.java))
        val sumIds = mgr.getAppWidgetIds(ComponentName(ctx, FleetSummaryWidget::class.java))
        if (listIds.isEmpty() && sumIds.isEmpty()) return
        val ms = load(ctx)
        val ts = ms.map { m -> thread { m.up = reachable(m.host, m.port) } }
        ts.forEach { it.join(4000) }
        val online = ms.count { it.up }
        for (id in listIds) mgr.updateAppWidget(id, listViews(ctx, ms, online))
        for (id in sumIds) mgr.updateAppWidget(id, summaryViews(ctx, ms, online))
    }

    private fun listViews(ctx: Context, ms: List<M>, online: Int): RemoteViews {
        val v = RemoteViews(ctx.packageName, R.layout.widget_list)
        v.setTextViewText(R.id.count, if (ms.isEmpty()) "" else "$online of ${ms.size} online")
        v.setViewVisibility(R.id.empty, if (ms.isEmpty()) android.view.View.VISIBLE else android.view.View.GONE)
        v.setOnClickPendingIntent(R.id.refresh, bc(ctx, FleetListWidget::class.java, ACTION_REFRESH, 1))
        v.setOnClickPendingIntent(R.id.root, open(ctx, 2))
        val rowIds = intArrayOf(R.id.r1, R.id.r2, R.id.r3, R.id.r4, R.id.r5)
        val dot = intArrayOf(R.id.d1, R.id.d2, R.id.d3, R.id.d4, R.id.d5)
        val name = intArrayOf(R.id.n1, R.id.n2, R.id.n3, R.id.n4, R.id.n5)
        val sub = intArrayOf(R.id.s1, R.id.s2, R.id.s3, R.id.s4, R.id.s5)
        val wk = intArrayOf(R.id.w1, R.id.w2, R.id.w3, R.id.w4, R.id.w5)
        for (i in 0 until ROWS) {
            val m = ms.getOrNull(i)
            if (m == null) { v.setViewVisibility(rowIds[i], android.view.View.GONE); continue }
            v.setViewVisibility(rowIds[i], android.view.View.VISIBLE)
            v.setTextColor(dot[i], if (m.up) Color.parseColor("#34D399") else Color.parseColor("#F87171"))
            v.setTextViewText(name[i], m.name)
            v.setTextViewText(sub[i], (if (m.up) "Online" else "Offline") + " · " + m.host)
            val canWake = !m.up && m.mac.isNotEmpty()
            v.setViewVisibility(wk[i], if (canWake) android.view.View.VISIBLE else android.view.View.GONE)
            if (canWake) v.setOnClickPendingIntent(wk[i], bc(ctx, FleetListWidget::class.java, ACTION_WAKE, 10 + i, m.mac))
            v.setOnClickPendingIntent(rowIds[i], open(ctx, 20 + i))
        }
        return v
    }

    private fun summaryViews(ctx: Context, ms: List<M>, online: Int): RemoteViews {
        val v = RemoteViews(ctx.packageName, R.layout.widget_summary)
        v.setTextViewText(R.id.big, if (ms.isEmpty()) "—" else "$online / ${ms.size}")
        v.setTextViewText(R.id.label, if (ms.isEmpty()) "no machines yet" else "machines online")
        v.setTextColor(R.id.big, if (ms.isNotEmpty() && online == ms.size) Color.parseColor("#34D399") else ctx.getColor(R.color.fw_text))
        v.setOnClickPendingIntent(R.id.root, open(ctx, 3))
        return v
    }

    fun refreshAsync(ctx: Context, done: (() -> Unit)? = null) {
        val app = ctx.applicationContext
        thread { try { update(app) } finally { done?.invoke() } }
    }

    fun handle(ctx: Context, intent: Intent, goAsync: () -> android.content.BroadcastReceiver.PendingResult?): Boolean {
        when (intent.action) {
            ACTION_REFRESH -> { val pr = goAsync(); refreshAsync(ctx) { pr?.finish() }; return true }
            ACTION_WAKE -> {
                val pr = goAsync(); val mac = intent.getStringExtra("mac") ?: ""
                val app = ctx.applicationContext
                thread {
                    val ok = wake(mac)
                    Handler(Looper.getMainLooper()).post { Toast.makeText(app, if (ok) "Wake signal sent. Give it a minute." else "Could not send the wake signal", Toast.LENGTH_SHORT).show() }
                    try { Thread.sleep(8000) } catch (e: Exception) {}
                    try { update(app) } finally { pr?.finish() }
                }
                return true
            }
        }
        return false
    }
}


class FleetListWidget : AppWidgetProvider() {
    override fun onUpdate(ctx: Context, mgr: AppWidgetManager, ids: IntArray) {
        val pr = goAsync(); FleetWidgets.refreshAsync(ctx) { pr.finish() }
    }
    override fun onReceive(ctx: Context, intent: Intent) {
        if (!FleetWidgets.handle(ctx, intent) { goAsync() }) super.onReceive(ctx, intent)
    }
}

class FleetSummaryWidget : AppWidgetProvider() {
    override fun onUpdate(ctx: Context, mgr: AppWidgetManager, ids: IntArray) {
        val pr = goAsync(); FleetWidgets.refreshAsync(ctx) { pr.finish() }
    }
}
