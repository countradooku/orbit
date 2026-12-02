package dev.orbit.mobile.push

import android.app.NotificationManager
import android.app.RemoteInput
import android.appwidget.AppWidgetManager
import android.appwidget.AppWidgetProvider
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.widget.RemoteViews
import com.google.firebase.messaging.FirebaseMessagingService
import com.google.firebase.messaging.RemoteMessage
import org.json.JSONObject
import org.unifiedpush.android.connector.FailedReason
import org.unifiedpush.android.connector.PushService
import org.unifiedpush.android.connector.data.PushEndpoint
import org.unifiedpush.android.connector.data.PushMessage
import java.net.HttpURLConnection
import java.net.URL
import kotlin.concurrent.thread

/**
 * UnifiedPush (the default): the distributor (ntfy or another) hands the
 * sealed bytes to this service. The endpoint goes to the app, which
 * registers it with each host (`PushCommand::Register`).
 */
class OrbitUnifiedPushService : PushService() {
    override fun onMessage(message: PushMessage, instance: String) = OrbitNotifier.onBytes(this, message.content)

    override fun onNewEndpoint(endpoint: PushEndpoint, instance: String) {
        getSharedPreferences("orbit_push", MODE_PRIVATE).edit().putString("unifiedpush_endpoint", endpoint.url).apply()
    }

    override fun onRegistrationFailed(reason: FailedReason, instance: String) {}

    override fun onUnregistered(instance: String) {
        getSharedPreferences("orbit_push", MODE_PRIVATE).edit().remove("unifiedpush_endpoint").apply()
    }
}

/** FCM (optional, through a relay): a data message with the blob in `o`. */
class OrbitFcmService : FirebaseMessagingService() {
    override fun onMessageReceived(message: RemoteMessage) {
        message.data["o"]?.let { OrbitNotifier.onBlob(this, it) }
    }

    override fun onNewToken(token: String) {
        getSharedPreferences("orbit_push", MODE_PRIVATE).edit().putString("fcm_token", token).apply()
    }
}

/**
 * A notification's button: Rust seals the answer, and it is posted to the
 * device's mailbox on the relay. The system asked for the fingerprint,
 * face or PIN first (`setAuthenticationRequired`).
 */
class OrbitActionReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val blob = intent.getStringExtra("blob") ?: return
        val action = intent.getStringExtra("action") ?: return
        val reply = RemoteInput.getResultsFromIntent(intent)?.getCharSequence("reply")?.toString()
        val pending = goAsync()
        thread {
            try {
                val (shown, host) = OrbitKeys.open(context, blob) ?: return@thread
                if (!shown.has("request") || host.mailbox.isEmpty()) return@thread
                val sealed = OrbitPush.answer(host.key, host.device, shown.getLong("thread"), shown.getLong("request"), action, reply) ?: return@thread
                val connection = URL(host.mailbox).openConnection() as HttpURLConnection
                connection.requestMethod = "POST"
                connection.doOutput = true
                connection.setRequestProperty("Content-Type", "text/plain")
                connection.outputStream.use { it.write(sealed.toByteArray()) }
                if (connection.responseCode == 202) {
                    context.getSystemService(NotificationManager::class.java).cancel(intent.getIntExtra("notification", 0))
                }
                connection.disconnect()
            } finally {
                pending.finish()
            }
        }
    }
}

/** Waiting, running and usage limits, from the last glances pushed. */
class OrbitGlanceWidget : AppWidgetProvider() {
    override fun onUpdate(context: Context, manager: AppWidgetManager, ids: IntArray) {
        val glances = context.getSharedPreferences("orbit_glance", Context.MODE_PRIVATE).all.values.mapNotNull { (it as? String)?.let(::JSONObject) }
        val waiting = glances.sumOf { it.optInt("waiting") }
        val running = glances.sumOf { it.optInt("running") }
        val limit = glances.flatMap { g -> (0 until (g.optJSONArray("limits")?.length() ?: 0)).map { g.getJSONArray("limits").getJSONObject(it) } }.firstOrNull()
        for (id in ids) {
            val views = RemoteViews(context.packageName, R.layout.orbit_glance_widget)
            views.setTextViewText(R.id.orbit_waiting, "$waiting waiting")
            views.setTextViewText(R.id.orbit_running, "$running working")
            views.setTextViewText(R.id.orbit_limit, limit?.let { "${it.getString("label")} · ${it.getInt("used_percent")}%" } ?: "")
            manager.updateAppWidget(id, views)
        }
    }
}
