package sbtbiswas.AidenOnTheGo.notifications

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import androidx.core.app.RemoteInput
import sbtbiswas.AidenOnTheGo.AidenOnTheGoApp

/** Intent contract shared by the live notification manager and its action receiver. */
object AidenNotificationActionContract {
    const val ACTION_APPROVE = "sbtbiswas.AidenOnTheGo.notifications.action.APPROVE"
    const val ACTION_DENY = "sbtbiswas.AidenOnTheGo.notifications.action.DENY"
    const val ACTION_REPLY = "sbtbiswas.AidenOnTheGo.notifications.action.REPLY"

    const val EXTRA_INSTANCE_ID = "sbtbiswas.AidenOnTheGo.notifications.extra.INSTANCE_ID"
    const val EXTRA_CHAT_ID = "sbtbiswas.AidenOnTheGo.notifications.extra.CHAT_ID"
    const val EXTRA_RUN_ID = "sbtbiswas.AidenOnTheGo.notifications.extra.RUN_ID"
    const val EXTRA_APPROVAL_ID = "sbtbiswas.AidenOnTheGo.notifications.extra.APPROVAL_ID"
    const val EXTRA_PROMPT_ID = "sbtbiswas.AidenOnTheGo.notifications.extra.PROMPT_ID"

    const val REMOTE_INPUT_REPLY = "aiden_notification_reply"
}

/** A validated notification action, ready to be sent to the paired Mac. */
sealed interface AidenNotificationAction {
    val instanceId: String
    val chatId: String
    val runId: String

    data class Approve(
        override val instanceId: String,
        override val chatId: String,
        override val runId: String,
        val approvalId: String
    ) : AidenNotificationAction

    data class Deny(
        override val instanceId: String,
        override val chatId: String,
        override val runId: String,
        val approvalId: String
    ) : AidenNotificationAction

    data class Reply(
        override val instanceId: String,
        override val chatId: String,
        override val runId: String,
        val promptId: String,
        val text: String
    ) : AidenNotificationAction
}

/**
 * Validates raw notification intents without touching Android framework objects,
 * so the rules stay unit-testable. Missing, unsafe or blank fields reject the
 * whole action instead of forwarding a partial request.
 */
object AidenNotificationActionParser {
    const val MAX_REPLY_CHARS = 4_000
    private val SAFE_IDENTIFIER = Regex("^[A-Za-z0-9._:-]{1,160}$")

    fun isSafeIdentifier(value: String?): Boolean =
        value != null && SAFE_IDENTIFIER.matches(value)

    fun parse(
        action: String?,
        instanceId: String?,
        chatId: String?,
        runId: String?,
        approvalId: String? = null,
        promptId: String? = null,
        replyText: String? = null
    ): AidenNotificationAction? {
        if (!isSafeIdentifier(instanceId) || !isSafeIdentifier(chatId) || !isSafeIdentifier(runId)) return null
        val safeInstanceId = instanceId!!
        val safeChatId = chatId!!
        val safeRunId = runId!!
        return when (action) {
            AidenNotificationActionContract.ACTION_APPROVE -> {
                if (!isSafeIdentifier(approvalId)) return null
                AidenNotificationAction.Approve(safeInstanceId, safeChatId, safeRunId, approvalId!!)
            }
            AidenNotificationActionContract.ACTION_DENY -> {
                if (!isSafeIdentifier(approvalId)) return null
                AidenNotificationAction.Deny(safeInstanceId, safeChatId, safeRunId, approvalId!!)
            }
            AidenNotificationActionContract.ACTION_REPLY -> {
                if (!isSafeIdentifier(promptId)) return null
                if (replyText == null || replyText.length > MAX_REPLY_CHARS) return null
                val text = replyText.trim()
                if (text.isEmpty() || text.length > MAX_REPLY_CHARS) return null
                AidenNotificationAction.Reply(safeInstanceId, safeChatId, safeRunId, promptId!!, text)
            }
            else -> null
        }
    }
}

/**
 * Thread-safe bridge between the manifest [AidenNotificationActionReceiver] and
 * the app container, which registers the handler that performs full pairing and
 * capability checks before sending to the paired Mac.
 */
class AidenNotificationActionDispatcher {
    fun interface Handler {
        fun onAction(action: AidenNotificationAction)
    }

    private val lock = Any()
    private var handler: Handler? = null

    fun setHandler(handler: Handler?) {
        synchronized(lock) { this.handler = handler }
    }

    fun registerHandler(handler: Handler?) = setHandler(handler)

    fun hasHandler(): Boolean = synchronized(lock) { handler != null }

    /** Dispatches [action] to the registered handler. Returns false when none is listening. */
    fun dispatch(action: AidenNotificationAction): Boolean {
        val active = synchronized(lock) { handler } ?: return false
        return try {
            active.onAction(action)
            true
        } catch (_: RuntimeException) {
            false
        }
    }

    companion object {
        val shared = AidenNotificationActionDispatcher()
    }
}

/**
 * Receives explicit broadcasts from Approve, Deny and quick-reply notification
 * actions, validates them, hands them to the shared dispatcher, and updates the
 * notification surface immediately.
 */
class AidenNotificationActionReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context?, intent: Intent?) {
        val pendingResult = goAsync()
        try {
            val appContext = context?.applicationContext ?: return
            val safeIntent = intent ?: return
            val remoteInput = RemoteInput.getResultsFromIntent(safeIntent)
            val replyText = remoteInput
                ?.getCharSequence(AidenNotificationActionContract.REMOTE_INPUT_REPLY)
                ?.toString()
            val action = AidenNotificationActionParser.parse(
                action = safeIntent.action,
                instanceId = safeIntent.getStringExtra(AidenNotificationActionContract.EXTRA_INSTANCE_ID),
                chatId = safeIntent.getStringExtra(AidenNotificationActionContract.EXTRA_CHAT_ID),
                runId = safeIntent.getStringExtra(AidenNotificationActionContract.EXTRA_RUN_ID),
                approvalId = safeIntent.getStringExtra(AidenNotificationActionContract.EXTRA_APPROVAL_ID),
                promptId = safeIntent.getStringExtra(AidenNotificationActionContract.EXTRA_PROMPT_ID),
                replyText = replyText
            ) ?: return
            // Touch the lazy container so its dispatcher handler is registered before dispatch.
            val app = appContext as? AidenOnTheGoApp
            val manager = if (app != null) {
                app.container.liveNotificationManager
            } else {
                AidenRemoteLiveNotificationManager(appContext)
            }
            if (!AidenNotificationActionDispatcher.shared.dispatch(action)) return
            when (action) {
                is AidenNotificationAction.Approve,
                is AidenNotificationAction.Deny -> manager.dismissNotification(action.chatId)
                is AidenNotificationAction.Reply -> manager.showSendingFeedback(action.chatId)
            }
        } finally {
            pendingResult.finish()
        }
    }
}
