package sbtbiswas.AidenOnTheGo.intents

import android.content.Context
import android.content.Intent
import androidx.core.content.pm.ShortcutInfoCompat
import androidx.core.content.pm.ShortcutManagerCompat
import androidx.core.graphics.drawable.IconCompat
import androidx.core.net.toUri
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.notifications.AidenDeepLink

/** One dynamic launcher shortcut projected from the shared intent catalog. */
data class AidenLauncherShortcutSpec(
    val id: String,
    val shortLabel: String,
    val longLabel: String,
    val uri: String,
    val rank: Int,
    val isBot: Boolean
)

/**
 * Pure projection of recent chats and favorite/recent Bots into launcher shortcuts.
 * Shortcut IDs are host-scoped so identical chat or Bot IDs on two paired computers never collide.
 */
object AidenLauncherShortcutPlanner {
    const val DEFAULT_MAX_COUNT = 4
    const val MAX_SHORT_LABEL_LENGTH = 25
    const val MAX_LONG_LABEL_LENGTH = 50
    const val DEFAULT_CHAT_LABEL = "Chat"
    const val DEFAULT_BOT_LABEL = "Bot"

    fun plan(
        catalog: AidenIntentCatalogSnapshot,
        maxCount: Int = DEFAULT_MAX_COUNT,
        redactSensitive: Boolean = false,
        chatFallbackLabel: String = DEFAULT_CHAT_LABEL,
        botFallbackLabel: String = DEFAULT_BOT_LABEL
    ): List<AidenLauncherShortcutSpec> {
        if (maxCount <= 0) return emptyList()
        val chatFallback = normalizeLabel(chatFallbackLabel).ifEmpty { DEFAULT_CHAT_LABEL }
        val botFallback = normalizeLabel(botFallbackLabel).ifEmpty { DEFAULT_BOT_LABEL }
        val installationIds = catalog.installations
            .filter { AidenDeepLink.isSafeId(it.id) }
            .mapTo(HashSet()) { it.id }
        if (installationIds.isEmpty()) return emptyList()

        val archivedByInstance = catalog.archivedWorkspaceIdsByInstance
            .mapValues { (_, ids) -> ids.filter { AidenDeepLink.isSafeId(it) }.toHashSet() }
        val archivedWorkspaceRecords = catalog.workspaces
            .asSequence()
            .filter {
                it.archived && it.instanceId in installationIds &&
                    AidenDeepLink.isSafeId(it.instanceId) && AidenDeepLink.isSafeId(it.id)
            }
            .mapTo(HashSet()) { WorkspaceKey(it.instanceId, it.id) }

        fun isArchived(instanceId: String, workspaceId: String?): Boolean {
            if (workspaceId == null) return false
            if (workspaceId in archivedByInstance[instanceId].orEmpty()) return true
            return WorkspaceKey(instanceId, workspaceId) in archivedWorkspaceRecords
        }

        val candidates = ArrayList<ShortcutCandidate>()

        for (chat in catalog.recentChats) {
            if (chat.instanceId !in installationIds) continue
            if (!AidenDeepLink.isSafeId(chat.instanceId) || !AidenDeepLink.isSafeId(chat.id)) continue
            val workspaceId = chat.workspaceId
            if (workspaceId != null && !AidenDeepLink.isSafeId(workspaceId)) continue
            if (isArchived(chat.instanceId, workspaceId)) continue
            candidates.add(
                ShortcutCandidate(
                    kind = ShortcutKind.CHAT,
                    instanceId = chat.instanceId,
                    objectId = chat.id,
                    label = chat.title,
                    favorite = false,
                    timestamp = chat.updatedAtEpochMs,
                    uri = AidenDeepLink.chatUrl(chat.instanceId, chat.id)
                )
            )
        }

        for (bot in catalog.bots) {
            if (bot.instanceId !in installationIds) continue
            if (!AidenDeepLink.isSafeId(bot.instanceId) || !AidenDeepLink.isSafeId(bot.id)) continue
            val uri = AidenDeepLink.botChatUrl(bot.id, bot.instanceId) ?: continue
            candidates.add(
                ShortcutCandidate(
                    kind = ShortcutKind.BOT,
                    instanceId = bot.instanceId,
                    objectId = bot.id,
                    label = bot.name,
                    favorite = bot.isFavorite,
                    timestamp = bot.lastActiveAtEpochMs,
                    uri = uri
                )
            )
        }

        return candidates
            .sortedWith(
                compareByDescending<ShortcutCandidate> { it.favorite }
                    .thenByDescending { it.timestamp }
                    .thenBy { if (it.kind == ShortcutKind.BOT) 1 else 0 }
                    .thenBy { it.instanceId }
                    .thenBy { it.objectId }
            )
            .distinctBy { it.kind to (it.instanceId to it.objectId) }
            .take(maxCount)
            .mapIndexed { rank, candidate ->
                val fallback = if (candidate.kind == ShortcutKind.BOT) botFallback else chatFallback
                val labelSource = if (redactSensitive) "" else candidate.label
                AidenLauncherShortcutSpec(
                    id = shortcutId(candidate.kind, candidate.instanceId, candidate.objectId),
                    shortLabel = truncateLabel(labelSource, MAX_SHORT_LABEL_LENGTH, fallback),
                    longLabel = truncateLabel(labelSource, MAX_LONG_LABEL_LENGTH, fallback),
                    uri = candidate.uri,
                    rank = rank,
                    isBot = candidate.kind == ShortcutKind.BOT
                )
            }
    }

    private fun shortcutId(kind: ShortcutKind, instanceId: String, objectId: String): String =
        "${if (kind == ShortcutKind.BOT) "bot" else "chat"}|$instanceId|$objectId"

    private fun truncateLabel(raw: String, maxChars: Int, fallback: String): String {
        val normalized = normalizeLabel(raw)
        val source = normalized.ifEmpty { fallback }
        if (source.length <= maxChars) return source
        if (maxChars <= 1) return "…"
        var end = maxChars - 1
        if (end > 0 && Character.isHighSurrogate(source[end - 1]) && Character.isLowSurrogate(source[end])) {
            end -= 1
        }
        val prefix = source.substring(0, end).trimEnd()
        return if (prefix.isEmpty()) "…" else "$prefix…"
    }

    private fun normalizeLabel(raw: String): String {
        val builder = StringBuilder(raw.length)
        var pendingSpace = false
        for (ch in raw) {
            when {
                Character.isISOControl(ch) || ch.isWhitespace() || Character.isSpaceChar(ch) -> {
                    if (builder.isNotEmpty()) pendingSpace = true
                }
                else -> {
                    if (pendingSpace) {
                        builder.append(' ')
                        pendingSpace = false
                    }
                    builder.append(ch)
                }
            }
        }
        return builder.toString()
    }

    private enum class ShortcutKind { CHAT, BOT }

    private data class WorkspaceKey(val instanceId: String, val workspaceId: String)

    private data class ShortcutCandidate(
        val kind: ShortcutKind,
        val instanceId: String,
        val objectId: String,
        val label: String,
        val favorite: Boolean,
        val timestamp: Long,
        val uri: String
    )
}

/** Maximum number of dynamic shortcuts the app asks the launcher for. */
const val MAX_DYNAMIC_SHORTCUTS = AidenLauncherShortcutPlanner.DEFAULT_MAX_COUNT

/**
 * Computes how many dynamic shortcut slots remain when static manifest shortcuts share the
 * launcher's combined per-activity shortcut cap. Never negative and never above [requestedMax].
 */
fun aidenAvailableDynamicShortcutSlots(
    platformLimit: Int,
    staticCount: Int,
    requestedMax: Int = MAX_DYNAMIC_SHORTCUTS
): Int {
    val remaining = platformLimit.coerceAtLeast(0) - staticCount.coerceAtLeast(0)
    return remaining.coerceIn(0, requestedMax.coerceAtLeast(0))
}

/**
 * Publishes dynamic launcher shortcuts through [ShortcutManagerCompat]. Every failure mode of the
 * platform launcher (rate limit, locked user, shortcut cap) is non-fatal and never leaks a title.
 */
object AidenLauncherShortcuts {
    fun publish(context: Context, specs: List<AidenLauncherShortcutSpec>) {
        val appContext = context.applicationContext ?: context
        try {
            val limit = dynamicShortcutLimit(appContext)
            val shortcuts = specs
                .asSequence()
                .filter {
                    it.id.isNotBlank() && it.shortLabel.isNotBlank() &&
                        it.longLabel.isNotBlank() && it.uri.isNotBlank()
                }
                .distinctBy { it.id }
                .sortedBy { it.rank }
                .take(limit)
                .map { spec ->
                    val intent = Intent(Intent.ACTION_VIEW, spec.uri.toUri())
                        .setPackage(appContext.packageName)
                    ShortcutInfoCompat.Builder(appContext, spec.id)
                        .setShortLabel(spec.shortLabel)
                        .setLongLabel(spec.longLabel)
                        .setIcon(IconCompat.createWithResource(appContext, R.mipmap.ic_launcher))
                        .setIntent(intent)
                        .setRank(spec.rank)
                        .build()
                }
                .toList()
            if (shortcuts.isEmpty()) {
                ShortcutManagerCompat.removeAllDynamicShortcuts(appContext)
            } else {
                ShortcutManagerCompat.setDynamicShortcuts(appContext, shortcuts)
            }
        } catch (_: RuntimeException) {
            // Launchers may reject updates while rate-limited, full, or locked.
        }
    }

    fun publish(
        context: Context,
        catalog: AidenIntentCatalogSnapshot,
        redactSensitive: Boolean = false
    ) {
        val appContext = context.applicationContext ?: context
        publish(
            appContext,
            AidenLauncherShortcutPlanner.plan(
                catalog,
                redactSensitive = redactSensitive,
                chatFallbackLabel = appContext.getString(R.string.shortcut_fallback_chat),
                botFallbackLabel = appContext.getString(R.string.shortcut_fallback_bot)
            )
        )
    }

    fun clear(context: Context) {
        val appContext = context.applicationContext ?: context
        try {
            ShortcutManagerCompat.removeAllDynamicShortcuts(appContext)
        } catch (_: RuntimeException) {
            // A locked or unavailable launcher has nothing to clear.
        }
    }

    private fun dynamicShortcutLimit(context: Context): Int {
        val platformLimit = try {
            ShortcutManagerCompat.getMaxShortcutCountPerActivity(context)
        } catch (_: RuntimeException) {
            0
        }
        val staticCount = try {
            ShortcutManagerCompat.getShortcuts(
                context,
                ShortcutManagerCompat.FLAG_MATCH_MANIFEST
            ).size
        } catch (_: RuntimeException) {
            0
        }
        return aidenAvailableDynamicShortcutSlots(platformLimit, staticCount)
    }
}
