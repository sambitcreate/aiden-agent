package sbtbiswas.AidenOnTheGo.widgets

import android.app.PendingIntent
import android.appwidget.AppWidgetManager
import android.appwidget.AppWidgetProvider
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.res.Resources
import androidx.core.net.toUri
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.withContext
import kotlinx.serialization.Serializable
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.Json
import sbtbiswas.AidenOnTheGo.R
import java.io.File
import java.nio.file.AtomicMoveNotSupportedException
import java.nio.file.Files
import java.nio.file.StandardCopyOption

@Serializable
data class AidenWidgetSnapshot(
    val pairedComputerCount: Int = 0,
    val onlineComputerCount: Int = 0,
    val needsYouCount: Int = 0,
    val activeRunCount: Int = 0,
    val headline: String? = null,
    val detail: String? = null,
    val topChatInstanceId: String? = null,
    val topChatId: String? = null,
    val redactSensitiveText: Boolean = false,
    val updatedAtEpochMs: Long = 0L
)

/**
 * Thread-safe, bounded JSON persistence for the Home Screen widget snapshot.
 * Reads are capped at 64 KiB and corrupt files are discarded so the next refresh
 * can recover cleanly. Cleared whenever the last pairing is removed.
 */
class AidenWidgetSnapshotStore(
    storageDir: File,
    private val ioDispatcher: CoroutineDispatcher = Dispatchers.IO
) {
    constructor(context: Context) : this(context.filesDir)

    private val file = File(storageDir, FILE_NAME)
    private val tempFile = File(storageDir, "$FILE_NAME.tmp")
    private val json = Json {
        ignoreUnknownKeys = true
        encodeDefaults = true
    }
    private val lock = Any()

    fun load(): AidenWidgetSnapshot? = synchronized(lock) {
        if (!file.isFile) return@synchronized null
        try {
            if (file.length() <= 0L || file.length() > MAX_BYTES) {
                discardCorruptFile()
                return@synchronized null
            }
            val bytes = readCapped()
            if (bytes == null) {
                discardCorruptFile()
                return@synchronized null
            }
            json.decodeFromString<AidenWidgetSnapshot>(String(bytes, Charsets.UTF_8))
        } catch (_: Exception) {
            discardCorruptFile()
            null
        }
    }

    /** Writes on the serialized IO dispatcher; await this before refreshing widgets. */
    suspend fun save(snapshot: AidenWidgetSnapshot) {
        withContext(ioDispatcher) { writeAtomically(snapshot) }
    }

    /** Removes the stored snapshot on unpair, including any interrupted temp write. */
    fun clear() {
        synchronized(lock) {
            runCatching { file.delete() }
            runCatching { tempFile.delete() }
        }
    }

    suspend fun clearOnIo() {
        withContext(ioDispatcher) { clear() }
    }

    private fun readCapped(): ByteArray? {
        val buffer = ByteArray(MAX_BYTES + 1)
        var total = 0
        file.inputStream().use { input ->
            while (total < buffer.size) {
                val read = input.read(buffer, total, buffer.size - total)
                if (read < 0) break
                total += read
            }
        }
        return if (total > MAX_BYTES) null else buffer.copyOf(total)
    }

    private fun discardCorruptFile() {
        runCatching { file.delete() }
    }

    private fun writeAtomically(snapshot: AidenWidgetSnapshot) {
        synchronized(lock) {
            try {
                val bytes = json.encodeToString(snapshot).toByteArray(Charsets.UTF_8)
                if (bytes.size > MAX_BYTES) return
                file.parentFile?.mkdirs()
                tempFile.writeBytes(bytes)
                try {
                    Files.move(
                        tempFile.toPath(),
                        file.toPath(),
                        StandardCopyOption.ATOMIC_MOVE,
                        StandardCopyOption.REPLACE_EXISTING
                    )
                } catch (_: AtomicMoveNotSupportedException) {
                    Files.move(
                        tempFile.toPath(),
                        file.toPath(),
                        StandardCopyOption.REPLACE_EXISTING
                    )
                }
            } catch (_: Exception) {
                runCatching { tempFile.delete() }
            }
        }
    }

    companion object {
        const val FILE_NAME = "aiden_widget_snapshot.json"
        const val MAX_BYTES = 64 * 1024
    }
}

enum class AidenWidgetQuickAction(val uri: String) {
    NEW_CHAT(AidenWidgetLinks.NEW_CHAT),
    LIVE_VOICE(AidenWidgetLinks.LIVE_VOICE),
    INBOX(AidenWidgetLinks.INBOX),
    WORKSPACES(AidenWidgetLinks.WORKSPACES),
    BOTS(AidenWidgetLinks.BOTS)
}

object AidenWidgetLinks {
    const val SCHEME = "aiden-otg"
    const val NEW_CHAT = "$SCHEME://new-chat"
    const val LIVE_VOICE = "$SCHEME://live-voice"
    const val INBOX = "$SCHEME://inbox"
    const val WORKSPACES = "$SCHEME://workspaces"
    const val BOTS = "$SCHEME://bots"

    private val safeIdPattern = Regex("^[A-Za-z0-9._:-]{1,160}$")

    fun quickActionUri(action: AidenWidgetQuickAction): String = action.uri

    /** `aiden-otg://chat/<chatId>?instance=<instanceId>` when both IDs are safe. */
    fun topChatUri(instanceId: String?, chatId: String?): String? {
        if (!isSafeId(instanceId) || !isSafeId(chatId)) return null
        return "$SCHEME://chat/$chatId?instance=$instanceId"
    }

    private fun isSafeId(value: String?): Boolean = value != null && safeIdPattern.matches(value)
}

data class AidenWidgetDisplayModel(
    val isUnpaired: Boolean,
    val pairedComputerCount: Int,
    val onlineComputerCount: Int,
    val needsYouCount: Int,
    val activeRunCount: Int,
    val headline: String?,
    val detail: String?,
    val topChatUri: String?,
    val tapUri: String,
    val isRedacted: Boolean,
    val updatedAtEpochMs: Long
) {
    val showsNeedsYouBadge: Boolean get() = needsYouCount > 0
    val showsHeadline: Boolean get() = !isRedacted && !headline.isNullOrBlank()
    val showsDetail: Boolean get() = !isRedacted && !detail.isNullOrBlank()

    companion object {
        private const val MAX_HEADLINE_LENGTH = 160
        private const val MAX_DETAIL_LENGTH = 240

        fun from(snapshot: AidenWidgetSnapshot?): AidenWidgetDisplayModel {
            val raw = snapshot ?: AidenWidgetSnapshot()
            if (raw.pairedComputerCount <= 0) {
                return AidenWidgetDisplayModel(
                    isUnpaired = true,
                    pairedComputerCount = 0,
                    onlineComputerCount = 0,
                    needsYouCount = 0,
                    activeRunCount = 0,
                    headline = null,
                    detail = null,
                    topChatUri = null,
                    tapUri = AidenWidgetLinks.INBOX,
                    isRedacted = raw.redactSensitiveText,
                    updatedAtEpochMs = raw.updatedAtEpochMs
                )
            }
            val paired = raw.pairedComputerCount
            val online = raw.onlineComputerCount.coerceIn(0, paired)
            val needsYou = raw.needsYouCount.coerceAtLeast(0)
            val activeRuns = raw.activeRunCount.coerceAtLeast(0)
            val redacted = raw.redactSensitiveText
            val headline = if (redacted) null else cleanText(raw.headline, MAX_HEADLINE_LENGTH)
            val detail = if (redacted) null else cleanText(raw.detail, MAX_DETAIL_LENGTH)
            val topChatUri = if (redacted) {
                null
            } else {
                AidenWidgetLinks.topChatUri(raw.topChatInstanceId, raw.topChatId)
            }
            return AidenWidgetDisplayModel(
                isUnpaired = false,
                pairedComputerCount = paired,
                onlineComputerCount = online,
                needsYouCount = needsYou,
                activeRunCount = activeRuns,
                headline = headline,
                detail = detail,
                topChatUri = topChatUri,
                tapUri = topChatUri ?: AidenWidgetLinks.INBOX,
                isRedacted = redacted,
                updatedAtEpochMs = raw.updatedAtEpochMs
            )
        }

        private fun cleanText(value: String?, maxLength: Int): String? {
            val collapsed = value?.trim()?.replace(Regex("\\s+"), " ") ?: return null
            if (collapsed.isEmpty()) return null
            if (collapsed.length <= maxLength) return collapsed
            return collapsed.take(maxLength - 1).trimEnd() + "…"
        }
    }
}

internal object AidenWidgetText {
    fun needsYouBadge(resources: Resources, count: Int): String =
        resources.getQuantityString(R.plurals.widget_badge_needs_you, count, count)

    fun needsYouItems(resources: Resources, count: Int): String =
        resources.getQuantityString(R.plurals.widget_needs_you_items, count, count)

    fun activeRunSummary(resources: Resources, count: Int): String =
        if (count <= 0) {
            resources.getString(R.string.widget_no_active_runs)
        } else {
            resources.getQuantityString(R.plurals.widget_active_run_count, count, count)
        }

    fun computerSummary(resources: Resources, display: AidenWidgetDisplayModel): String {
        val online = display.onlineComputerCount
        if (online <= 0) return resources.getString(R.string.widget_no_computers_online)
        return if (online < display.pairedComputerCount) {
            resources.getQuantityString(
                R.plurals.widget_computers_online_partial,
                online,
                online,
                display.pairedComputerCount
            )
        } else {
            resources.getQuantityString(R.plurals.widget_computers_online, online, online)
        }
    }
}

internal fun aidenWidgetPendingIntent(context: Context, requestCode: Int, uri: String): PendingIntent {
    val intent = Intent(Intent.ACTION_VIEW, uri.toUri())
        .setPackage(context.packageName)
        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP)
    return PendingIntent.getActivity(
        context,
        requestCode,
        intent,
        PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
    )
}

internal object AidenWidgetWork {
    val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
}

object AidenWidgets {
    /** Asks both Home Screen widget providers to re-read the snapshot and redraw. */
    fun refreshAll(context: Context) {
        val appContext = context.applicationContext
        val manager = AppWidgetManager.getInstance(appContext)
        refresh(appContext, manager, AidenQuickActionsWidgetProvider::class.java)
        refresh(appContext, manager, AidenActiveRunsWidgetProvider::class.java)
    }

    private fun refresh(context: Context, manager: AppWidgetManager, provider: Class<out AppWidgetProvider>) {
        val widgetIds = manager.getAppWidgetIds(ComponentName(context, provider))
        if (widgetIds.isEmpty()) return
        val update = Intent(context, provider).apply {
            action = AppWidgetManager.ACTION_APPWIDGET_UPDATE
            putExtra(AppWidgetManager.EXTRA_APPWIDGET_IDS, widgetIds)
        }
        context.sendBroadcast(update)
    }
}
