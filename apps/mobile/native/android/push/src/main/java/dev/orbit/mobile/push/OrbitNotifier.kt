package dev.orbit.mobile.push

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.RemoteInput
import android.appwidget.AppWidgetManager
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.util.Base64
import org.json.JSONObject

/** Shows what Rust decided for a pushed notice. */
object OrbitNotifier {
    private const val ALERTS = "orbit.alerts"
    private const val URGENT = "orbit.urgent"
    private const val LIVE = "orbit.live"

    /** `bytes`: the sealed blob as UnifiedPush delivers it. */
    fun onBytes(context: Context, bytes: ByteArray) =
        onBlob(context, Base64.encodeToString(bytes, Base64.URL_SAFE or Base64.NO_PADDING or Base64.NO_WRAP))

    fun onBlob(context: Context, blob: String) {
        val (shown, host) = OrbitKeys.open(context, blob) ?: return
        when (shown.getString("kind")) {
            "glance" -> {
                context.getSharedPreferences("orbit_glance", Context.MODE_PRIVATE).edit()
                    .putString(host.host, shown.getJSONObject("glance").toString()).apply()
                val manager = AppWidgetManager.getInstance(context)
                val ids = manager.getAppWidgetIds(ComponentName(context, OrbitGlanceWidget::class.java))
                context.sendBroadcast(Intent(context, OrbitGlanceWidget::class.java).setAction(AppWidgetManager.ACTION_APPWIDGET_UPDATE).putExtra(AppWidgetManager.EXTRA_APPWIDGET_IDS, ids))
            }
            "live" -> showLive(context, shown)
            else -> showAlert(context, shown, blob)
        }
    }

    private fun channels(context: Context): NotificationManager {
        val manager = context.getSystemService(NotificationManager::class.java)
        manager.createNotificationChannel(NotificationChannel(URGENT, "Needs you", NotificationManager.IMPORTANCE_HIGH))
        manager.createNotificationChannel(NotificationChannel(ALERTS, "Finished turns", NotificationManager.IMPORTANCE_DEFAULT))
        manager.createNotificationChannel(NotificationChannel(LIVE, "Running agents", NotificationManager.IMPORTANCE_LOW))
        return manager
    }

    private fun openIntent(context: Context, url: String): PendingIntent =
        PendingIntent.getActivity(
            context, url.hashCode(),
            Intent(Intent.ACTION_VIEW, Uri.parse(url)).setPackage(context.packageName),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )

    private fun id(shown: JSONObject): Int = shown.getString("group").hashCode()

    private fun showAlert(context: Context, shown: JSONObject, blob: String) {
        val manager = channels(context)
        val builder = Notification.Builder(context, if (shown.getBoolean("urgent")) URGENT else ALERTS)
            .setSmallIcon(android.R.drawable.stat_notify_chat)
            .setContentTitle(shown.getString("title"))
            .setSubText(shown.getString("subtitle"))
            .setContentText(shown.getString("body"))
            .setStyle(Notification.BigTextStyle().bigText(shown.getString("body")))
            .setGroup(shown.getString("group"))
            .setAutoCancel(true)
            .setContentIntent(openIntent(context, shown.getString("open_url")))
        val actions = shown.getJSONArray("actions")
        for (i in 0 until actions.length()) {
            val a = actions.getJSONObject(i)
            val intent = Intent(context, OrbitActionReceiver::class.java)
                .putExtra("blob", blob).putExtra("action", a.getString("id")).putExtra("notification", id(shown))
            val pending = PendingIntent.getBroadcast(
                context, (blob + a.getString("id")).hashCode(), intent,
                // Mutable only where a reply's text must be filled in.
                (if (a.optBoolean("text_input")) PendingIntent.FLAG_MUTABLE else PendingIntent.FLAG_IMMUTABLE) or PendingIntent.FLAG_UPDATE_CURRENT,
            )
            val action = Notification.Action.Builder(null, a.getString("label"), pending)
            if (a.optBoolean("text_input")) action.addRemoteInput(RemoteInput.Builder("reply").setLabel(a.getString("label")).build())
            // The fingerprint, face or PIN before the answer goes (Android 12+).
            if (Build.VERSION.SDK_INT >= 31 && a.optBoolean("authenticate")) action.setAuthenticationRequired(true)
            builder.addAction(action.build())
        }
        manager.notify(id(shown), builder.build())
    }

    /** A running turn: an ongoing notification, promoted to a Live Update where the system offers it. */
    private fun showLive(context: Context, shown: JSONObject) {
        val manager = channels(context)
        val live = shown.getJSONObject("live")
        val phase = live.getString("phase")
        val ended = phase == "finished" || phase == "failed" || phase == "stopped"
        if (ended) {
            manager.cancel(id(shown))
            return
        }
        val builder = Notification.Builder(context, LIVE)
            .setSmallIcon(android.R.drawable.stat_notify_sync)
            .setContentTitle(live.getString("title"))
            .setContentText(listOf(live.getString("status"), live.getString("queued")).filter { it.isNotEmpty() }.joinToString(" · "))
            .setSubText(shown.getString("subtitle"))
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setUsesChronometer(true)
            .setWhen(live.getLong("started_ms"))
            .setContentIntent(openIntent(context, shown.getString("open_url")))
        if (Build.VERSION.SDK_INT >= 36) {
            builder.setStyle(Notification.ProgressStyle().setProgressIndeterminate(true))
            builder.setRequestPromotedOngoing(true)
        }
        manager.notify(id(shown), builder.build())
    }
}
