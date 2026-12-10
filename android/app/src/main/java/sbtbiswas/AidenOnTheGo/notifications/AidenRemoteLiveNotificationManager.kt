package sbtbiswas.AidenOnTheGo.notifications

import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.net.toUri
import sbtbiswas.AidenOnTheGo.AidenOnTheGoApp
import sbtbiswas.AidenOnTheGo.MainActivity
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.diagnostics.AidenDiagnosticArea
import sbtbiswas.AidenOnTheGo.diagnostics.AidenDiagnosticCode
import sbtbiswas.AidenOnTheGo.diagnostics.AidenDiagnosticEvent
import sbtbiswas.AidenOnTheGo.diagnostics.AidenDiagnosticOutcome
import sbtbiswas.AidenOnTheGo.diagnostics.AidenDiagnostics

class AidenRemoteLiveNotificationManager(private val context: Context) {
    private val notificationManager =
        context.getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager

    fun showAgentProgressNotification(
        instanceId: String,
        sessionId: String,
        sessionTitle: String,
        status: AgentRunActivityStatus,
        currentActivity: String,
        responseExcerpt: String
    ) {
        if (!NotificationManagerCompat.from(context).areNotificationsEnabled()) return
        val safeTitle = AgentRunActivitySanitizer.sessionTitle(sessionTitle)
        val safeActivity = AgentRunActivitySanitizer.activityLine(currentActivity)
        val safeExcerpt = AgentRunActivitySanitizer.responseExcerpt(responseExcerpt)
        val statusLine = context.getString(R.string.notification_agent_status_line, context.getString(status.titleRes), safeActivity)
        val deepLinkUri = AidenDeepLink.chatUrl(instanceId, sessionId).toUri()
        val intent = Intent(Intent.ACTION_VIEW, deepLinkUri, context, MainActivity::class.java).apply {
            flags = Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP
        }

        val pendingIntent = PendingIntent.getActivity(
            context,
            sessionId.hashCode(),
            intent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        )

        val notification = NotificationCompat.Builder(context, AidenOnTheGoApp.AGENT_RUN_CHANNEL_ID)
            .setSmallIcon(R.mipmap.ic_launcher)
            .setContentTitle(safeTitle)
            .setContentText(statusLine)
            .setStyle(
                NotificationCompat.BigTextStyle()
                    .bigText(
                        if (safeExcerpt.isNotEmpty()) {
                            "$statusLine\n\n$safeExcerpt"
                        } else {
                            statusLine
                        }
                    )
            )
            .setContentIntent(pendingIntent)
            .setOngoing(status != AgentRunActivityStatus.COMPLETE && status != AgentRunActivityStatus.FAILED && status != AgentRunActivityStatus.CANCELLED)
            .setAutoCancel(true)
            // Each streamed update replaces the same notification; only the first may alert.
            .setOnlyAlertOnce(true)
            .build()

        try {
            notificationManager.notify(sessionId.hashCode(), notification)
        } catch (_: SecurityException) {
            // Android 13+ can revoke notification permission while a stream is active.
            AidenDiagnostics.record(AidenDiagnosticArea.NOTIFICATION, AidenDiagnosticEvent.NOTIFICATION_FAILED, AidenDiagnosticOutcome.DEGRADED, AidenDiagnosticCode.UNAVAILABLE)
        }
    }

    fun dismissNotification(sessionId: String) {
        notificationManager.cancel(sessionId.hashCode())
    }
}
