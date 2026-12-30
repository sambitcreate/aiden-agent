package sbtbiswas.AidenOnTheGo.notifications

import android.app.KeyguardManager
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import androidx.core.app.RemoteInput
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull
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

/** Outcome of delivering a notification action to the paired Mac. */
enum class AidenNotificationActionResult { DISPATCHED, REJECTED, FAILED }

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
    private var syncHandler: Handler? = null
    private var suspendHandler: (suspend (AidenNotificationAction) -> AidenNotificationActionResult)? = null

    fun setHandler(handler: Handler?) {
        synchronized(lock) {
            syncHandler = handler
            suspendHandler = null
        }
    }

    /** Backward-compatible registration for callers that only have a fire-and-forget handler. */
    fun registerHandler(handler: Handler?) = setHandler(handler)

    fun registerSuspendHandler(handler: (suspend (AidenNotificationAction) -> AidenNotificationActionResult)?) {
        synchronized(lock) {
            suspendHandler = handler
            if (handler != null) syncHandler = null
        }
    }

    fun hasHandler(): Boolean = synchronized(lock) { syncHandler != null || suspendHandler != null }

    /** Legacy synchronous dispatch. Returns false when no handler is listening or it throws. */
    fun dispatch(action: AidenNotificationAction): Boolean {
        val active = synchronized(lock) { syncHandler }
        if (active != null) {
            return try {
                active.onAction(action)
                true
            } catch (_: RuntimeException) {
                false
            }
        }
        if (!synchronized(lock) { suspendHandler != null }) return false
        return kotlinx.coroutines.runBlocking {
            dispatchSuspend(action) == AidenNotificationActionResult.DISPATCHED
        }
    }

    /** Runs the registered handler to completion and reports whether the action was delivered. */
    suspend fun dispatchSuspend(action: AidenNotificationAction): AidenNotificationActionResult {
        val activeSuspend: (suspend (AidenNotificationAction) -> AidenNotificationActionResult)?
        val activeSync: Handler?
        synchronized(lock) {
            activeSuspend = suspendHandler
            activeSync = syncHandler
        }
        if (activeSuspend != null) {
            return try {
                activeSuspend(action)
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (_: Exception) {
                AidenNotificationActionResult.FAILED
            }
        }
        if (activeSync != null) {
            return try {
                activeSync.onAction(action)
                AidenNotificationActionResult.DISPATCHED
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (_: Exception) {
                AidenNotificationActionResult.FAILED
            }
        }
        return AidenNotificationActionResult.REJECTED
    }

    companion object {
        val shared = AidenNotificationActionDispatcher()
    }
}

/**
 * Receives explicit broadcasts from Approve, Deny and quick-reply notification
 * actions, validates them, hands them to the shared dispatcher off the main
 * thread, and updates the notification surface only after delivery succeeds.
 */
class AidenNotificationActionReceiver internal constructor(
    private val isDeviceLockedProvider: (Context) -> Boolean
) : BroadcastReceiver() {
    constructor() : this({ context ->
        (context.getSystemService(Context.KEYGUARD_SERVICE) as? KeyguardManager)?.isDeviceLocked == true
    })

    override fun onReceive(context: Context?, intent: Intent?) {
        val safeContext = context ?: return
        val safeIntent = intent ?: return
        if (isDeviceLockedProvider(safeContext)) return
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
        val appContext = safeContext.applicationContext ?: return
        // Touch the lazy container so its dispatcher handler is registered before dispatch.
        val app = appContext as? AidenOnTheGoApp
        val manager = if (app != null) {
            app.container.liveNotificationManager
        } else {
            AidenRemoteLiveNotificationManager(appContext)
        }
        val pendingResult = goAsync()
        CoroutineScope(SupervisorJob() + Dispatchers.IO).launch {
            try {
                val result = withTimeoutOrNull(ACTION_TIMEOUT_MILLIS) {
                    AidenNotificationActionDispatcher.shared.dispatchSuspend(action)
                } ?: AidenNotificationActionResult.FAILED
                if (result == AidenNotificationActionResult.DISPATCHED) {
                    when (action) {
                        is AidenNotificationAction.Approve,
                        is AidenNotificationAction.Deny -> manager.dismissNotification(action.chatId)
                        is AidenNotificationAction.Reply -> manager.showSendingFeedback(action.chatId)
                    }
                }
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (_: Exception) {
                // A failed action must release the broadcast and leave the notification intact.
            } finally {
                pendingResult.finish()
            }
        }
    }

    private companion object {
        const val ACTION_TIMEOUT_MILLIS = 8_000L
    }
}
