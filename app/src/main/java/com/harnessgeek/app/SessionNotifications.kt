package com.harnessgeek.app

import android.Manifest
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import java.util.UUID
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.put

internal object SessionNotificationLink {
    private fun action(context: Context) = "${context.packageName}.OPEN_SESSION"

    fun intent(context: Context, sessionId: String): Intent = Intent(context, MainActivity::class.java)
        .setAction(action(context))
        .setData(Uri.Builder().scheme("harnessgeek").authority("session").appendPath(sessionId).build())
        .addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP)

    fun sessionId(context: Context, intent: Intent): String? {
        val data = intent.data ?: return null
        if (intent.action != action(context) || data.scheme != "harnessgeek" || data.authority != "session") return null
        return data.pathSegments.singleOrNull()?.takeIf(::isSessionId)
    }
}

internal fun isSessionId(value: String): Boolean = runCatching {
    val uuid = UUID.fromString(value)
    uuid.toString() == value && uuid.version() == 4 && uuid.variant() == 2
}.getOrDefault(false)

internal class SessionNotifications(private val context: Context) {
    private val manager = context.getSystemService(NotificationManager::class.java)

    /** Runs on the main thread alongside activity visibility changes. */
    fun handle(operation: String, payload: JsonObject, visible: Boolean): JsonObject {
        if (operation != "notification.session") return frontendError("UNSUPPORTED", "unknown frontend operation")
        val sessionId = (payload["session_id"] as? JsonPrimitive)?.contentOrNull?.takeIf(::isSessionId)
            ?: return frontendError("INVALID_ARGUMENT", "invalid session notification ID")
        val message = when ((payload["kind"] as? JsonPrimitive)?.contentOrNull) {
            "question" -> R.string.notice_question
            "completed" -> R.string.notice_completed
            "failed" -> R.string.notice_failed
            else -> return frontendError("INVALID_ARGUMENT", "invalid session notification kind")
        }
        if (visible) return buildJsonObject { put("posted", false) }
        if (context.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED ||
            !manager.areNotificationsEnabled()
        ) {
            return frontendError("PERMISSION_DENIED", "Android notifications are disabled")
        }
        manager.createNotificationChannel(
            NotificationChannel(CHANNEL, context.getString(R.string.notice_session_channel), NotificationManager.IMPORTANCE_DEFAULT)
        )
        if (manager.getNotificationChannel(CHANNEL)?.importance == NotificationManager.IMPORTANCE_NONE) {
            return frontendError("PERMISSION_DENIED", "Android conversation notifications are disabled")
        }
        val openSession = PendingIntent.getActivity(
            context, 0, SessionNotificationLink.intent(context, sessionId), PendingIntent.FLAG_IMMUTABLE,
        )
        val title = (payload["title"] as? JsonPrimitive)?.contentOrNull?.trim()?.ifEmpty { null }
            ?: context.getString(R.string.app_name)
        val notification = Notification.Builder(context, CHANNEL)
            .setSmallIcon(R.drawable.ic_launcher_monochrome)
            .setContentTitle(title)
            .setContentText(context.getString(message))
            .setContentIntent(openSession)
            .setAutoCancel(true)
            .setOnlyAlertOnce(true)
            .setVisibility(Notification.VISIBILITY_PRIVATE)
            .build()
        manager.notify(sessionId, SESSION_NOTICE_ID, notification)
        return buildJsonObject { put("posted", true) }
    }

    companion object {
        const val CHANNEL = "conversations"
        private const val SESSION_NOTICE_ID = 1

        fun cancel(context: Context, sessionId: String) {
            context.getSystemService(NotificationManager::class.java)?.cancel(sessionId, SESSION_NOTICE_ID)
        }
    }
}

internal fun frontendError(code: String, reason: String): JsonObject = buildJsonObject {
    put("error", buildJsonObject {
        put("code", code)
        put("reason", reason)
    })
}
