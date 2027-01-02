package sbtbiswas.AidenOnTheGo.notifications

import android.annotation.SuppressLint
import android.app.Notification
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.os.Build
import androidx.annotation.RequiresApi
import androidx.annotation.StringRes
import androidx.core.app.NotificationBuilderWithBuilderAccessor
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.app.RemoteInput
import androidx.core.net.toUri
import sbtbiswas.AidenOnTheGo.AidenOnTheGoApp
import sbtbiswas.AidenOnTheGo.MainActivity
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.diagnostics.AidenDiagnosticArea
import sbtbiswas.AidenOnTheGo.diagnostics.AidenDiagnosticCode
import sbtbiswas.AidenOnTheGo.diagnostics.AidenDiagnosticEvent
import sbtbiswas.AidenOnTheGo.diagnostics.AidenDiagnosticOutcome
import sbtbiswas.AidenOnTheGo.diagnostics.AidenDiagnostics

/** Progress and short critical text computed for a LiveUpdate notification. */
data class AidenLiveUpdateProgress(
    val percent: Int,
    val max: Int,
    val indeterminate: Boolean,
    val shortCriticalText: String
)

/** Generic short status shown by the system on the LiveUpdate chip; never chat content. */
enum class AidenLiveUpdateCritical(@param:StringRes val textRes: Int) {
    RUNNING(R.string.notification_v2_live_running),
    NEEDS_ATTENTION(R.string.notification_v2_live_needs_you),
    FINISHED(R.string.notification_v2_live_done),
    FAILED(R.string.notification_v2_live_failed),
    CANCELLED(R.string.notification_v2_live_stopped)
}

/**
 * Deterministic progress and status copy for ongoing live notifications. The
 * percentage advances with the run's phase so API 36 LiveUpdate promotion and
 * the API 26-35 progress fallback agree without any stream-side bookkeeping.
 */
object AidenLiveUpdate {
    const val MAX_PROGRESS = 100

    fun progressPercent(status: AgentRunActivityStatus): Int = when (status) {
        AgentRunActivityStatus.STARTING -> 10
        AgentRunActivityStatus.THINKING -> 25
        AgentRunActivityStatus.SEARCHING_FILES -> 40
        AgentRunActivityStatus.READING_FILES -> 45
        AgentRunActivityStatus.USING_TOOL -> 55
        AgentRunActivityStatus.RUNNING_COMMAND -> 65
        AgentRunActivityStatus.RESPONDING -> 80
        AgentRunActivityStatus.WAITING_FOR_APPROVAL,
        AgentRunActivityStatus.WAITING_FOR_ANSWER -> 90
        AgentRunActivityStatus.COMPLETE,
        AgentRunActivityStatus.FAILED,
        AgentRunActivityStatus.CANCELLED -> 100
    }.coerceIn(0, MAX_PROGRESS)

    fun critical(status: AgentRunActivityStatus): AidenLiveUpdateCritical = when (status) {
        AgentRunActivityStatus.WAITING_FOR_APPROVAL,
        AgentRunActivityStatus.WAITING_FOR_ANSWER -> AidenLiveUpdateCritical.NEEDS_ATTENTION
        AgentRunActivityStatus.COMPLETE -> AidenLiveUpdateCritical.FINISHED
        AgentRunActivityStatus.FAILED -> AidenLiveUpdateCritical.FAILED
        AgentRunActivityStatus.CANCELLED -> AidenLiveUpdateCritical.CANCELLED
        else -> AidenLiveUpdateCritical.RUNNING
    }

    fun shortCriticalText(status: AgentRunActivityStatus, resolve: (Int) -> String): String =
        resolve(critical(status).textRes)

    fun progress(status: AgentRunActivityStatus, resolve: (Int) -> String): AidenLiveUpdateProgress =
        progress(status, overridePercent = null, resolve = resolve)

    fun progress(
        status: AgentRunActivityStatus,
        overridePercent: Int?,
        resolve: (Int) -> String
    ): AidenLiveUpdateProgress = AidenLiveUpdateProgress(
        percent = (overridePercent ?: progressPercent(status)).coerceIn(0, MAX_PROGRESS),
        max = MAX_PROGRESS,
        indeterminate = false,
        shortCriticalText = shortCriticalText(status, resolve)
    )
}

/**
 * On API 36 this applies the platform [Notification.ProgressStyle] so the
 * notification can be promoted as an Android 16 LiveUpdate; older APIs fall
 * back to the plain progress fields set on the compat builder.
 */
@SuppressLint("RestrictedApi")
@RequiresApi(36)
private class AidenProgressStyle36(
    private val progress: AidenLiveUpdateProgress
) : NotificationCompat.Style() {
    override fun apply(builder: NotificationBuilderWithBuilderAccessor) {
        val platformStyle = Notification.ProgressStyle()
            .setStyledByProgress(true)
            .setProgressIndeterminate(progress.indeterminate)
        if (!progress.indeterminate) {
            platformStyle.setProgress(progress.percent)
        }
        builder.builder.setStyle(platformStyle)
    }
}

class AidenRemoteLiveNotificationManager(
    private val context: Context,
    private val preferencesProvider: () -> AidenNotificationPreferences = { AidenNotificationPreferences() }
) {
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
        showAgentProgressNotification(
            instanceId = instanceId,
            sessionId = sessionId,
            sessionTitle = sessionTitle,
            status = status,
            currentActivity = currentActivity,
            responseExcerpt = responseExcerpt,
            runId = null,
            approvalId = null,
            questionId = null
        )
    }

    /**
     * Streams a run's live notification. The extra identifiers enable Approve/Deny
     * and quick-reply notification actions when the run is waiting on the person.
     * Callers must only supply [questionId] for single-question prompts so multi-question
     * prompts open the full questionnaire in the chat instead of offering Quick Reply.
     */
    fun showAgentProgressNotification(
        instanceId: String,
        sessionId: String,
        sessionTitle: String,
        status: AgentRunActivityStatus,
        currentActivity: String,
        responseExcerpt: String,
        runId: String?,
        approvalId: String?,
        questionId: String?
    ) {
        if (!NotificationManagerCompat.from(context).areNotificationsEnabled()) return
        val preferences = preferencesProvider()
        if (!preferences.allows(status)) {
            // Turning a category off also clears any stale live banner for this chat.
            dismissNotification(sessionId)
            return
        }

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

        val ongoing = status != AgentRunActivityStatus.COMPLETE &&
            status != AgentRunActivityStatus.FAILED &&
            status != AgentRunActivityStatus.CANCELLED
        val shownExcerpt = if (preferences.showMessageText) safeExcerpt else ""
        val bigText = if (shownExcerpt.isNotEmpty()) "$statusLine\n\n$shownExcerpt" else statusLine
        val hasExpandedText = shownExcerpt.isNotEmpty()

        val builder = NotificationCompat.Builder(context, AidenOnTheGoApp.AGENT_RUN_CHANNEL_ID)
            .setSmallIcon(SMALL_ICON_RES)
            .setContentTitle(safeTitle)
            .setContentText(statusLine)
            .setContentIntent(pendingIntent)
            .setOngoing(ongoing)
            .setAutoCancel(true)
            // Each streamed update replaces the same notification; only the first may alert.
            .setOnlyAlertOnce(true)

        if (ongoing) {
            val progress = AidenLiveUpdate.progress(status) { context.getString(it) }
            builder
                .setCategory(NotificationCompat.CATEGORY_PROGRESS)
                .setProgress(progress.max, progress.percent, progress.indeterminate)
                .setRequestPromotedOngoing(true)
                .setShortCriticalText(progress.shortCriticalText)
            if (Build.VERSION.SDK_INT >= 36 && shouldUseProgressStyle36(Build.VERSION.SDK_INT, ongoing = true, hasExpandedText = hasExpandedText)) {
                builder.setStyle(AidenProgressStyle36(progress))
            } else {
                builder.setStyle(NotificationCompat.BigTextStyle().bigText(bigText))
            }
        } else {
            builder.setStyle(NotificationCompat.BigTextStyle().bigText(bigText))
        }

        if (preferences.hideSensitiveOnLockScreen) {
            val publicSummary = aidenRedactedPublicSummary(
                status = status,
                sessionTitle = sessionTitle,
                currentActivity = currentActivity,
                responseExcerpt = responseExcerpt
            ) { context.getString(it) }
            builder
                .setVisibility(NotificationCompat.VISIBILITY_PRIVATE)
                .setPublicVersion(buildPublicSummaryNotification(publicSummary, pendingIntent, ongoing))
        } else {
            builder.setVisibility(NotificationCompat.VISIBILITY_PUBLIC)
        }

        addActionButtons(
            builder = builder,
            status = status,
            instanceId = instanceId,
            chatId = sessionId,
            runId = runId,
            approvalId = approvalId,
            questionId = questionId
        )

        val notification = builder.build()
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

    /** Brief acknowledgment after a quick reply is handed to the action dispatcher. */
    fun showSendingFeedback(sessionId: String) {
        if (!NotificationManagerCompat.from(context).areNotificationsEnabled()) return
        val preferences = preferencesProvider()
        val title = context.getString(R.string.notification_v2_redacted_title)
        val text = context.getString(R.string.notification_v2_action_sending)
        val builder = NotificationCompat.Builder(context, AidenOnTheGoApp.AGENT_RUN_CHANNEL_ID)
            .setSmallIcon(SMALL_ICON_RES)
            .setContentTitle(title)
            .setContentText(text)
            .setAutoCancel(true)
            .setOnlyAlertOnce(true)
        if (preferences.hideSensitiveOnLockScreen) {
            builder
                .setVisibility(NotificationCompat.VISIBILITY_PRIVATE)
                .setPublicVersion(
                    NotificationCompat.Builder(context, AidenOnTheGoApp.AGENT_RUN_CHANNEL_ID)
                        .setSmallIcon(SMALL_ICON_RES)
                        .setContentTitle(title)
                        .setContentText(text)
                        .setVisibility(NotificationCompat.VISIBILITY_PUBLIC)
                        .build()
                )
        } else {
            builder.setVisibility(NotificationCompat.VISIBILITY_PUBLIC)
        }
        try {
            notificationManager.notify(sessionId.hashCode(), builder.build())
        } catch (_: SecurityException) {
            AidenDiagnostics.record(AidenDiagnosticArea.NOTIFICATION, AidenDiagnosticEvent.NOTIFICATION_FAILED, AidenDiagnosticOutcome.DEGRADED, AidenDiagnosticCode.UNAVAILABLE)
        }
    }

    /**
     * Ongoing notification for [AidenActiveRunService], used while active runs
     * are being monitored. API 36 promotes it as a LiveUpdate; API 26-35 keeps
     * the calm progress fallback.
     */
    fun buildActiveRunsNotification(
        activeRuns: Int,
        status: AgentRunActivityStatus = AgentRunActivityStatus.THINKING,
        progressPercent: Int? = null
    ): Notification {
        val preferences = preferencesProvider()
        val count = activeRuns.coerceAtLeast(1)
        val title = context.getString(R.string.notification_v2_redacted_title)
        val text = context.resources.getQuantityString(R.plurals.notification_v2_active_runs_ongoing, count, count)
        val progress = AidenLiveUpdate.progress(status, progressPercent) { context.getString(it) }
        val publicSummary = aidenRedactedPublicSummary(status) { context.getString(it) }
        val launchIntent = Intent(context, MainActivity::class.java).apply {
            flags = Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP
        }
        val contentIntent = PendingIntent.getActivity(
            context,
            ACTIVE_RUNS_NOTIFICATION_ID,
            launchIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        )

        val builder = NotificationCompat.Builder(context, AidenOnTheGoApp.AGENT_RUN_CHANNEL_ID)
            .setSmallIcon(SMALL_ICON_RES)
            .setContentTitle(title)
            .setContentText(text)
            .setContentIntent(contentIntent)
            .setOngoing(true)
            .setAutoCancel(false)
            .setOnlyAlertOnce(true)
            .setCategory(NotificationCompat.CATEGORY_PROGRESS)
            .setProgress(progress.max, progress.percent, progress.indeterminate)
            .setRequestPromotedOngoing(true)
            .setShortCriticalText(progress.shortCriticalText)
        if (Build.VERSION.SDK_INT >= 36) {
            builder.setStyle(AidenProgressStyle36(progress))
        }

        if (preferences.hideSensitiveOnLockScreen) {
            builder
                .setVisibility(NotificationCompat.VISIBILITY_PRIVATE)
                .setPublicVersion(buildPublicSummaryNotification(publicSummary, contentIntent, ongoing = true))
        } else {
            builder.setVisibility(NotificationCompat.VISIBILITY_PUBLIC)
        }
        return builder.build()
    }

    private fun buildPublicSummaryNotification(
        summary: AidenPublicNotificationSummary,
        contentIntent: PendingIntent,
        ongoing: Boolean
    ): Notification = NotificationCompat.Builder(context, AidenOnTheGoApp.AGENT_RUN_CHANNEL_ID)
        .setSmallIcon(SMALL_ICON_RES)
        .setContentTitle(summary.title)
        .setContentText(summary.text)
        .setContentIntent(contentIntent)
        .setOngoing(ongoing)
        .setAutoCancel(true)
        .setOnlyAlertOnce(true)
        .setVisibility(NotificationCompat.VISIBILITY_PUBLIC)
        .build()

    private fun addActionButtons(
        builder: NotificationCompat.Builder,
        status: AgentRunActivityStatus,
        instanceId: String,
        chatId: String,
        runId: String?,
        approvalId: String?,
        questionId: String?
    ) {
        if (!supportsAuthenticatedNotificationActions(Build.VERSION.SDK_INT)) return
        if (runId == null || !AidenNotificationActionParser.isSafeIdentifier(instanceId) ||
            !AidenNotificationActionParser.isSafeIdentifier(chatId) ||
            !AidenNotificationActionParser.isSafeIdentifier(runId)
        ) return

        when (status) {
            AgentRunActivityStatus.WAITING_FOR_APPROVAL -> {
                if (!AidenNotificationActionParser.isSafeIdentifier(approvalId)) return
                val id = approvalId!!
                val approveIntent = notificationActionIntent(
                    action = AidenNotificationActionContract.ACTION_APPROVE,
                    instanceId = instanceId,
                    chatId = chatId,
                    runId = runId,
                    approvalId = id
                )
                val approvePendingIntent = PendingIntent.getBroadcast(
                    context,
                    actionRequestCode(chatId, id, AidenNotificationActionContract.ACTION_APPROVE),
                    approveIntent,
                    PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
                )
                val denyIntent = notificationActionIntent(
                    action = AidenNotificationActionContract.ACTION_DENY,
                    instanceId = instanceId,
                    chatId = chatId,
                    runId = runId,
                    approvalId = id
                )
                val denyPendingIntent = PendingIntent.getBroadcast(
                    context,
                    actionRequestCode(chatId, id, AidenNotificationActionContract.ACTION_DENY),
                    denyIntent,
                    PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
                )
                builder.addAction(
                    NotificationCompat.Action.Builder(
                        SMALL_ICON_RES,
                        context.getString(R.string.notification_v2_action_approve),
                        approvePendingIntent
                    )
                        .setAuthenticationRequired(true)
                        .build()
                ).addAction(
                    NotificationCompat.Action.Builder(
                        SMALL_ICON_RES,
                        context.getString(R.string.notification_v2_action_deny),
                        denyPendingIntent
                    )
                        .setAuthenticationRequired(true)
                        .build()
                )
            }
            AgentRunActivityStatus.WAITING_FOR_ANSWER -> {
                if (!AidenNotificationActionParser.isSafeIdentifier(questionId)) return
                val id = questionId!!
                val replyIntent = notificationActionIntent(
                    action = AidenNotificationActionContract.ACTION_REPLY,
                    instanceId = instanceId,
                    chatId = chatId,
                    runId = runId,
                    promptId = id
                )
                val replyFlags = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                    PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_MUTABLE
                } else {
                    PendingIntent.FLAG_UPDATE_CURRENT
                }
                val replyPendingIntent = PendingIntent.getBroadcast(
                    context,
                    actionRequestCode(chatId, id, AidenNotificationActionContract.ACTION_REPLY),
                    replyIntent,
                    replyFlags
                )
                val remoteInput = RemoteInput.Builder(AidenNotificationActionContract.REMOTE_INPUT_REPLY)
                    .setLabel(context.getString(R.string.notification_v2_reply_hint))
                    .build()
                val replyAction = NotificationCompat.Action.Builder(
                    SMALL_ICON_RES,
                    context.getString(R.string.notification_v2_action_reply),
                    replyPendingIntent
                )
                    .addRemoteInput(remoteInput)
                    .setAllowGeneratedReplies(false)
                    .setShowsUserInterface(false)
                    .setAuthenticationRequired(true)
                    .build()
                builder.addAction(replyAction)
            }
            else -> Unit
        }
    }

    private fun notificationActionIntent(
        action: String,
        instanceId: String,
        chatId: String,
        runId: String,
        approvalId: String? = null,
        promptId: String? = null
    ): Intent = Intent(context, AidenNotificationActionReceiver::class.java).apply {
        this.action = action
        setPackage(context.packageName)
        putExtra(AidenNotificationActionContract.EXTRA_INSTANCE_ID, instanceId)
        putExtra(AidenNotificationActionContract.EXTRA_CHAT_ID, chatId)
        putExtra(AidenNotificationActionContract.EXTRA_RUN_ID, runId)
        if (approvalId != null) putExtra(AidenNotificationActionContract.EXTRA_APPROVAL_ID, approvalId)
        if (promptId != null) putExtra(AidenNotificationActionContract.EXTRA_PROMPT_ID, promptId)
    }

    private fun actionRequestCode(chatId: String, targetId: String, action: String): Int =
        "$chatId\u0000$targetId\u0000$action".hashCode()

    companion object {
        const val ACTIVE_RUNS_NOTIFICATION_ID = 0x0A1D
        internal val SMALL_ICON_RES: Int = R.drawable.ic_stat_aiden

        /**
         * `Notification.Action.Builder.setAuthenticationRequired(true)` is only enforced on
         * Android 12 (API 31) and later; omit Approve, Deny, and Reply actions on API 26-30
         * so locked devices cannot trigger sensitive actions without unlocking.
         */
        internal fun supportsAuthenticatedNotificationActions(sdkInt: Int): Boolean =
            sdkInt >= Build.VERSION_CODES.S

        /**
         * Uses Android 16's [Notification.ProgressStyle] for ongoing runs when there is no
         * expanded reply/prompt excerpt to show; otherwise preserves [NotificationCompat.BigTextStyle]
         * so expanded text is never lost on API 36+.
         */
        internal fun shouldUseProgressStyle36(
            sdkInt: Int,
            ongoing: Boolean,
            hasExpandedText: Boolean
        ): Boolean = sdkInt >= 36 && ongoing && !hasExpandedText
    }
}
