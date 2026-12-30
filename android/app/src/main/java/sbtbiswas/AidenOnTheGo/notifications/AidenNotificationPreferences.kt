package sbtbiswas.AidenOnTheGo.notifications

import androidx.annotation.StringRes
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import kotlinx.serialization.Serializable
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.Json
import sbtbiswas.AidenOnTheGo.R
import java.io.File
import java.nio.file.AtomicMoveNotSupportedException
import java.nio.file.Files
import java.nio.file.StandardCopyOption

/**
 * Device-local notification choices. Never sent to a paired Mac. The defaults
 * are privacy-first: lock-screen notifications hide chat titles, prompts, tool
 * names and response excerpts until the person explicitly turns that off.
 */
@Serializable
data class AidenNotificationPreferences(
    val hideSensitiveOnLockScreen: Boolean = true,
    val approvalsAndQuestionsEnabled: Boolean = true,
    val finishedRunsEnabled: Boolean = true,
    val botRoutinesEnabled: Boolean = true,
    val liveUpdatesEnabled: Boolean = true,
    val runFailedEnabled: Boolean = true,
    val showMessageText: Boolean = true,
    val replyTextOnLockScreen: Boolean = false,
    val quietInOpenChat: Boolean = true
) {
    /** Whether a live run status may be posted under these category toggles. */
    fun allows(status: AgentRunActivityStatus): Boolean = when (status) {
        AgentRunActivityStatus.WAITING_FOR_APPROVAL,
        AgentRunActivityStatus.WAITING_FOR_ANSWER -> approvalsAndQuestionsEnabled
        AgentRunActivityStatus.FAILED -> finishedRunsEnabled && runFailedEnabled
        AgentRunActivityStatus.COMPLETE,
        AgentRunActivityStatus.CANCELLED -> finishedRunsEnabled
        else -> liveUpdatesEnabled
    }
}

/**
 * Persists [AidenNotificationPreferences] as a small JSON file on [ioDispatcher].
 * Construction never touches disk; the initial read and every write run on the
 * IO dispatcher. Writes are serialized through one actor and use an atomic
 * temp-file move, so concurrent updates cannot reorder or leave a partial file.
 */
class AidenNotificationPreferencesStore(
    private val storageDir: File,
    ioDispatcher: CoroutineDispatcher = Dispatchers.IO
) {
    private val json = Json {
        ignoreUnknownKeys = true
        encodeDefaults = true
    }
    private val storeFile = File(storageDir, FILE_NAME)
    private val _preferences = MutableStateFlow(AidenNotificationPreferences())
    val preferences: StateFlow<AidenNotificationPreferences> = _preferences.asStateFlow()

    private val persistRequests = Channel<PersistRequest>(Channel.UNLIMITED)
    private val loaded = CompletableDeferred<Unit>()
    private val scope = CoroutineScope(SupervisorJob() + ioDispatcher)
    private val pendingAcks = mutableSetOf<CompletableDeferred<Unit>>()
    private var hasLocalMutation = false
    @Volatile
    private var closed = false

    init {
        scope.launch {
            try {
                val disk = readFromDisk()
                synchronized(this@AidenNotificationPreferencesStore) {
                    if (disk != null && !hasLocalMutation && !closed) {
                        _preferences.value = disk
                    }
                }
                loaded.complete(Unit)
                for (request in persistRequests) {
                    val snapshot = synchronized(this@AidenNotificationPreferencesStore) { _preferences.value }
                    writeToDisk(snapshot)
                    request.ack?.complete(Unit)
                }
            } finally {
                loaded.complete(Unit)
                drainPersistRequests()
                completePendingAcks()
            }
        }
    }

    /** Waits for the initial disk read to finish. */
    suspend fun awaitLoaded() {
        loaded.await()
    }

    /** Waits until every change made before this call has reached disk. */
    suspend fun flush() {
        loaded.await()
        val ack = CompletableDeferred<Unit>()
        synchronized(this) {
            if (closed) return
            if (persistRequests.trySend(PersistRequest(ack)).isFailure) return
            pendingAcks.add(ack)
        }
        try {
            ack.await()
        } finally {
            synchronized(this) { pendingAcks.remove(ack) }
        }
    }

    /**
     * Applies [transform] in memory and schedules a serialized write. Returns the
     * resulting preferences. Updates made before the initial disk read wins over
     * the stored file so an early tap is never lost.
     */
    @Synchronized
    fun update(transform: (AidenNotificationPreferences) -> AidenNotificationPreferences): AidenNotificationPreferences {
        val current = _preferences.value
        if (closed) return current
        val updated = transform(current)
        if (updated == current) return current
        hasLocalMutation = true
        _preferences.value = updated
        persistRequests.trySend(PersistRequest(null))
        return updated
    }

    /** Stops the writer actor. Call [flush] first to guarantee pending edits reached disk. */
    fun close() {
        synchronized(this) {
            if (closed) return
            closed = true
        }
        completePendingAcks()
        persistRequests.close()
        loaded.complete(Unit)
        drainPersistRequests()
        scope.cancel()
    }

    private fun completePendingAcks() {
        val acks = synchronized(this) {
            pendingAcks.toList().also { pendingAcks.clear() }
        }
        acks.forEach { it.complete(Unit) }
    }

    private fun drainPersistRequests() {
        while (true) {
            val request = persistRequests.tryReceive().getOrNull() ?: break
            request.ack?.complete(Unit)
        }
    }

    private fun readFromDisk(): AidenNotificationPreferences? {
        if (!storeFile.exists() || storeFile.length() > MAXIMUM_BYTES) return null
        return try {
            json.decodeFromString<AidenNotificationPreferences>(storeFile.readText(Charsets.UTF_8))
        } catch (_: Exception) {
            // A corrupt or unreadable file falls back to privacy-safe defaults.
            null
        }
    }

    private fun writeToDisk(preferences: AidenNotificationPreferences) {
        try {
            val encoded = json.encodeToString(preferences)
            if (encoded.toByteArray(Charsets.UTF_8).size > MAXIMUM_BYTES) return
            storageDir.mkdirs()
            val temporary = File.createTempFile("notification_preferences.", ".tmp", storageDir)
            try {
                temporary.writeText(encoded, Charsets.UTF_8)
                try {
                    Files.move(
                        temporary.toPath(),
                        storeFile.toPath(),
                        StandardCopyOption.ATOMIC_MOVE,
                        StandardCopyOption.REPLACE_EXISTING
                    )
                } catch (_: AtomicMoveNotSupportedException) {
                    Files.move(
                        temporary.toPath(),
                        storeFile.toPath(),
                        StandardCopyOption.REPLACE_EXISTING
                    )
                }
            } finally {
                if (temporary.exists()) temporary.delete()
            }
        } catch (_: Exception) {
            // Persistence failure leaves the in-memory choice usable for this session.
        }
    }

    private class PersistRequest(val ack: CompletableDeferred<Unit>?)

    companion object {
        const val FILE_NAME = "notification_preferences.json"
        const val MAXIMUM_BYTES = 64L * 1024L
    }
}

/** The only title/text allowed in a notification's public (lock-screen) version. */
data class AidenPublicNotificationSummary(val title: String, val text: String)

/**
 * Builds the generic lock-screen summary for [status]. Chat titles, prompts,
 * tool names, workspace paths and response excerpts are accepted only so callers
 * cannot interpolate them: they are deliberately ignored and never returned.
 */
fun aidenRedactedPublicSummary(
    status: AgentRunActivityStatus,
    @Suppress("UNUSED_PARAMETER") sessionTitle: String = "",
    @Suppress("UNUSED_PARAMETER") currentActivity: String = "",
    @Suppress("UNUSED_PARAMETER") responseExcerpt: String = "",
    resolve: (Int) -> String
): AidenPublicNotificationSummary = AidenPublicNotificationSummary(
    title = resolve(R.string.notification_v2_redacted_title),
    text = resolve(aidenRedactedPublicTextRes(status))
)

@StringRes
internal fun aidenRedactedPublicTextRes(status: AgentRunActivityStatus): Int = when (status) {
    AgentRunActivityStatus.WAITING_FOR_APPROVAL,
    AgentRunActivityStatus.WAITING_FOR_ANSWER -> R.string.notification_v2_redacted_needs_attention
    AgentRunActivityStatus.COMPLETE,
    AgentRunActivityStatus.FAILED,
    AgentRunActivityStatus.CANCELLED -> R.string.notification_v2_redacted_run_finished
    else -> R.string.notification_v2_redacted_run_in_progress
}
