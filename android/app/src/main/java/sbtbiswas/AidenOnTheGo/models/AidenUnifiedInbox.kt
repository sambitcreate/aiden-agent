package sbtbiswas.AidenOnTheGo.models

import sbtbiswas.AidenOnTheGo.networking.AidenRemoteClient
import java.time.Instant

/**
 * The segments over the unified Inbox: everything waiting on the person, what is
 * running, recent activity, and chats marked Done.
 */
enum class AidenInboxSegment {
    NEEDS_YOU,
    RUNNING,
    RECENT,
    DONE
}

/** What one unified row says about itself, across chats and Bots. */
enum class AidenUnifiedInboxRowState {
    NEEDS_APPROVAL,
    NEEDS_INPUT,
    RUNNING,
    FAILED,
    READY,
    IDLE
}

/** One titled run of rows in the unified Inbox. */
enum class AidenUnifiedInboxSectionKind {
    NEEDS_YOU,
    PINNED,
    UPDATES,
    EARLIER,
    RUNNING,
    DONE
}

data class AidenUnifiedInboxSection(
    val kind: AidenUnifiedInboxSectionKind,
    val entries: List<AidenUnifiedInboxEntry>
)

/** When a Bot is the Inbox's business (iOS `AidenBotAttention`, spec decision 2). */
object AidenBotAttention {
    /** Open "Needs you" cards, a wait the Mac reports, or a session stopped on the person. */
    fun needsYou(bot: AidenBotSummary): Boolean =
        (bot.issueCount ?: 0) > 0 ||
            bot.needsYou ||
            bot.sessionState == AidenBotSessionState.INTERRUPTED ||
            bot.sessionState == AidenBotSessionState.NEEDS_MODEL

    fun isRunning(bot: AidenBotSummary): Boolean = bot.sessionState == AidenBotSessionState.RUNNING

    /** The row's reason line. Nil for a Bot that is none of the Inbox's business. */
    fun reason(bot: AidenBotSummary): String? {
        val issues = bot.issueCount ?: 0
        if (issues > 0) return if (issues == 1) "1 thing needs you" else "$issues things need you"
        // Before Working: a running turn that waits on the person is waiting, not working.
        if (bot.needsYou) return "Waiting for you"
        return when (bot.sessionState) {
            AidenBotSessionState.INTERRUPTED -> "Interrupted"
            AidenBotSessionState.NEEDS_MODEL -> "Needs an AI model"
            AidenBotSessionState.RUNNING -> "Working"
            else -> null
        }
    }
}

/**
 * One host's Inbox inputs, as the unified Inbox last saw them. Nothing here reads
 * the network: the store turns these snapshots into rows and prompt cards, so it
 * works with a live host registry and with fixtures in unit tests.
 */
data class AidenUnifiedInboxHostInput(
    val instanceId: String,
    val deviceId: String = "",
    val machineName: String = instanceId,
    val isOnline: Boolean = true,
    val chats: List<AidenChatSummary> = emptyList(),
    val bots: List<AidenBotSummary> = emptyList(),
    val workspaces: List<AidenWorkspace> = emptyList(),
    /** The host's live client; null for saved snapshots and pure unit-test inputs. */
    val client: AidenRemoteClient? = null,
    /** Revision 73 (`runs:prompt-snapshot`): direct pending prompt reads for prompts. */
    val supportsPromptSnapshot: Boolean = false,
    val supportsReadState: Boolean = false,
    val supportsTriage: Boolean = false,
    val isBlocked: Boolean = false,
    /** Optional source of prompt grant access; when present the store uses the negotiated grants. */
    val installation: AidenInstallation? = null,
    val server: AidenServer? = null
)

/**
 * One row in the unified Inbox, from a Workspace chat or a Bot conversation on
 * any paired computer. [id] is the host-local chat or Bot id; [key] is the
 * host-scoped identity (two computers can both have a chat named `default`).
 */
data class AidenUnifiedInboxEntry(
    val instanceId: String,
    val deviceId: String,
    val machineName: String,
    val showsMachineBadge: Boolean,
    val id: String,
    val title: String,
    val subtitle: String,
    val workspaceName: String?,
    val botSummary: AidenBotSummary?,
    val isBot: Boolean,
    val rowState: AidenUnifiedInboxRowState,
    val updatedAt: Instant,
    val unread: Boolean,
    val pinned: Boolean,
    val snoozedUntil: Instant?,
    val doneAt: Instant?,
    /** The chat source row when [isBot] is false, for prompt cards and triage. */
    val chatSummary: AidenChatSummary? = null,
    /** Where the row sits in the Inbox projection. Null for Bot rows. */
    val placement: AidenInboxPlacement? = null,
    val isOnline: Boolean = true,
    val offer: AidenInboxRowOffer = AidenInboxRowOffer(),
    val tier: Int = 0,
    val supportsTriage: Boolean = false
) {
    /** Host-scoped identity, safe as a list key across machines. */
    val key: String get() = hostScopedKey(instanceId, deviceId, id)

    val isNeedsYou: Boolean
        get() = rowState == AidenUnifiedInboxRowState.NEEDS_APPROVAL ||
            rowState == AidenUnifiedInboxRowState.NEEDS_INPUT ||
            rowState == AidenUnifiedInboxRowState.FAILED

    val isRunning: Boolean get() = rowState == AidenUnifiedInboxRowState.RUNNING

    companion object {
        fun hostScopedKey(instanceId: String, deviceId: String, id: String): String {
            fun segment(value: String) = "${value.length}:$value"
            return segment(instanceId) + segment(deviceId) + segment(id)
        }
    }
}

/**
 * Every host's Inbox projection merged into the Inbox sections, matching iOS
 * `AidenUnifiedInbox.make`: Needs you by tier then oldest first; pinned,
 * updates and earlier newest first; running oldest first; Done newest first.
 * Ties break by instance, device and object id, so the order never depends on
 * the order snapshots arrive in.
 */
data class AidenUnifiedInboxSnapshot(
    val needsYou: List<AidenUnifiedInboxEntry> = emptyList(),
    val pinned: List<AidenUnifiedInboxEntry> = emptyList(),
    val updates: List<AidenUnifiedInboxEntry> = emptyList(),
    val earlier: List<AidenUnifiedInboxEntry> = emptyList(),
    val running: List<AidenUnifiedInboxEntry> = emptyList(),
    val done: List<AidenUnifiedInboxEntry> = emptyList(),
    val earlierOverflow: Int = 0,
    /** Unique Needs-you rows on online, non-blocked hosts. */
    val needsYouCount: Int = 0,
    val machineCount: Int = 0,
    val supportsTriage: Boolean = false
) {
    val showsMachineBadges: Boolean get() = machineCount > 1
    val recent: List<AidenUnifiedInboxEntry> get() = pinned + updates + earlier
    val runningCount: Int get() = running.size
}

object AidenUnifiedInbox {
    fun make(
        hosts: List<AidenUnifiedInboxHostInput>,
        now: Instant,
        earlierLimit: Int = AidenInbox.EARLIER_LIMIT
    ): AidenUnifiedInboxSnapshot {
        val uniqueHosts = ArrayList<AidenUnifiedInboxHostInput>(hosts.size)
        val seenHosts = HashSet<Pair<String, String>>()
        for (host in hosts) {
            if (host.isBlocked) continue
            if (!seenHosts.add(host.instanceId to host.deviceId)) continue
            uniqueHosts += host
        }
        val machineCount = uniqueHosts.map { it.instanceId }.distinct().size
        val showsBadge = machineCount > 1

        var needsYouCount = 0
        var supportsTriage = false
        val needsYou = mutableListOf<AidenUnifiedInboxEntry>()
        val pinned = mutableListOf<AidenUnifiedInboxEntry>()
        val updates = mutableListOf<AidenUnifiedInboxEntry>()
        val earlier = mutableListOf<AidenUnifiedInboxEntry>()
        val running = mutableListOf<AidenUnifiedInboxEntry>()
        val done = mutableListOf<AidenUnifiedInboxEntry>()
        val seenRows = HashSet<String>()
        val seenDone = HashSet<String>()

        for (host in uniqueHosts) {
            if (host.supportsTriage) supportsTriage = true
            val workspaceNames = host.workspaces.associate { it.id to AidenNoWorkspace.label(it) }
            val projection = AidenInboxProjection.make(
                chats = host.chats,
                workspaceNames = workspaceNames,
                openChatId = null,
                now = now,
                searchText = "",
                showAllEarlier = true,
                earlierLimit = Int.MAX_VALUE
            )
            val botsNeedingYou = uniqueBots(host.bots.filter { AidenBotAttention.needsYou(it) })
            if (host.isOnline) {
                needsYouCount += projection.needsYou.map { it.id }.toSet().size
                needsYouCount += botsNeedingYou.size
            }

            fun chatEntry(row: AidenInboxRow, isPinned: Boolean = false, isDone: Boolean = false): AidenUnifiedInboxEntry? {
                val summary = row.summary
                val rowKey = AidenUnifiedInboxEntry.hostScopedKey(host.instanceId, host.deviceId, summary.id)
                if (isDone) {
                    if (!seenDone.add(rowKey)) return null
                } else {
                    if (!seenRows.add(rowKey)) return null
                }
                val workspaceName = workspaceNames[summary.workspaceId]
                return AidenUnifiedInboxEntry(
                    instanceId = host.instanceId,
                    deviceId = host.deviceId,
                    machineName = host.machineName,
                    showsMachineBadge = showsBadge,
                    id = summary.id,
                    title = summary.title,
                    subtitle = workspaceName.orEmpty(),
                    workspaceName = workspaceName,
                    botSummary = null,
                    isBot = false,
                    rowState = chatRowState(summary),
                    updatedAt = summary.updatedAt,
                    unread = summary.unread,
                    pinned = isPinned,
                    snoozedUntil = summary.snoozedUntil,
                    doneAt = summary.doneAt,
                    chatSummary = summary,
                    placement = row.placement,
                    isOnline = host.isOnline,
                    offer = AidenInbox.rowOffer(
                        summary = summary,
                        isOpen = false,
                        now = now,
                        supportsReadState = host.supportsReadState,
                        supportsTriage = host.supportsTriage
                    ),
                    tier = row.placement.tier,
                    supportsTriage = host.supportsTriage
                )
            }

            needsYou += projection.needsYou.mapNotNull { chatEntry(it) }
            pinned += projection.pinned.mapNotNull { chatEntry(it, isPinned = true) }
            updates += projection.updates.mapNotNull { chatEntry(it) }
            earlier += projection.earlier.mapNotNull { chatEntry(it) }

            for (summary in host.chats) {
                val doneAt = doneAt(summary) ?: continue
                done += chatEntry(
                    AidenInboxRow(summary, AidenInboxPlacement.hidden(doneAt)),
                    isDone = true
                ) ?: continue
            }

            if (host.isOnline) {
                running += projection.working.mapNotNull { chatEntry(it) }
            } else {
                // A run can't be confirmed on a machine that's gone: its rows stay
                // in Recent, marked last seen running, rather than in Running.
                val workingPinned = projection.working.filter { it.summary.pinnedAt != null }
                val workingUnpinned = projection.working.filter { it.summary.pinnedAt == null }
                pinned += workingPinned.mapNotNull { chatEntry(it, isPinned = true) }
                updates += workingUnpinned.mapNotNull { chatEntry(it) }
            }

            fun botEntry(bot: AidenBotSummary): AidenUnifiedInboxEntry? {
                val rowKey = AidenUnifiedInboxEntry.hostScopedKey(host.instanceId, host.deviceId, bot.id)
                if (!seenRows.add(rowKey)) return null
                val state = if (AidenBotAttention.needsYou(bot)) {
                    AidenUnifiedInboxRowState.NEEDS_INPUT
                } else {
                    AidenUnifiedInboxRowState.RUNNING
                }
                return AidenUnifiedInboxEntry(
                    instanceId = host.instanceId,
                    deviceId = host.deviceId,
                    machineName = host.machineName,
                    showsMachineBadge = showsBadge,
                    id = bot.id,
                    title = bot.name,
                    subtitle = AidenBotAttention.reason(bot).orEmpty(),
                    workspaceName = null,
                    botSummary = bot,
                    isBot = true,
                    rowState = state,
                    updatedAt = bot.updatedAt,
                    unread = false,
                    pinned = false,
                    snoozedUntil = null,
                    doneAt = null,
                    chatSummary = null,
                    placement = null,
                    isOnline = host.isOnline,
                    offer = AidenInboxRowOffer(),
                    tier = AidenInbox.TIER_INPUT,
                    supportsTriage = host.supportsTriage
                )
            }

            needsYou += botsNeedingYou.mapNotNull { botEntry(it) }
            if (host.isOnline) {
                val runningBots = uniqueBots(
                    host.bots.filter { AidenBotAttention.isRunning(it) && !AidenBotAttention.needsYou(it) }
                )
                running += runningBots.mapNotNull { botEntry(it) }
            }
        }

        val sortedNeedsYou = needsYou.sortedWith(AidenNeedsYouOrder)
        val sortedPinned = pinned.sortedWith(AidenNewestFirstOrder)
        val sortedUpdates = updates.sortedWith(AidenNewestFirstOrder)
        val sortedEarlier = earlier.sortedWith(AidenNewestFirstOrder)
        val sortedRunning = running.sortedWith(AidenOldestFirstOrder)
        val sortedDone = done.sortedWith(AidenDoneNewestFirstOrder)

        val limit = earlierLimit.coerceAtLeast(0)
        val shownEarlier: List<AidenUnifiedInboxEntry>
        val earlierOverflow: Int
        if (sortedEarlier.size > limit) {
            shownEarlier = sortedEarlier.take(limit)
            earlierOverflow = sortedEarlier.size - shownEarlier.size
        } else {
            shownEarlier = sortedEarlier
            earlierOverflow = 0
        }

        return AidenUnifiedInboxSnapshot(
            needsYou = sortedNeedsYou,
            pinned = sortedPinned,
            updates = sortedUpdates,
            earlier = shownEarlier,
            running = sortedRunning,
            done = sortedDone,
            earlierOverflow = earlierOverflow,
            needsYouCount = needsYouCount,
            machineCount = machineCount,
            supportsTriage = supportsTriage
        )
    }

    fun entries(snapshot: AidenUnifiedInboxSnapshot, segment: AidenInboxSegment): List<AidenUnifiedInboxEntry> =
        when (segment) {
            AidenInboxSegment.NEEDS_YOU -> snapshot.needsYou
            AidenInboxSegment.RUNNING -> snapshot.running
            AidenInboxSegment.RECENT -> snapshot.recent
            AidenInboxSegment.DONE -> snapshot.done
        }

    fun sections(snapshot: AidenUnifiedInboxSnapshot, segment: AidenInboxSegment): List<AidenUnifiedInboxSection> {
        val parts = when (segment) {
            AidenInboxSegment.NEEDS_YOU -> listOf(
                AidenUnifiedInboxSectionKind.NEEDS_YOU to snapshot.needsYou
            )
            AidenInboxSegment.RUNNING -> listOf(
                AidenUnifiedInboxSectionKind.RUNNING to snapshot.running
            )
            AidenInboxSegment.RECENT -> listOf(
                AidenUnifiedInboxSectionKind.PINNED to snapshot.pinned,
                AidenUnifiedInboxSectionKind.UPDATES to snapshot.updates,
                AidenUnifiedInboxSectionKind.EARLIER to snapshot.earlier
            )
            AidenInboxSegment.DONE -> listOf(
                AidenUnifiedInboxSectionKind.DONE to snapshot.done
            )
        }
        return parts.mapNotNull { (kind, rows) ->
            if (rows.isEmpty()) null else AidenUnifiedInboxSection(kind, rows)
        }
    }

    /** The trailing state a row shows from its chat's live state. */
    fun chatRowState(summary: AidenChatSummary): AidenUnifiedInboxRowState = when (summary.displayRowState) {
        AidenChatRowState.NEEDS_APPROVAL -> AidenUnifiedInboxRowState.NEEDS_APPROVAL
        AidenChatRowState.NEEDS_INPUT -> AidenUnifiedInboxRowState.NEEDS_INPUT
        AidenChatRowState.WORKING -> AidenUnifiedInboxRowState.RUNNING
        AidenChatRowState.IDLE -> when {
            summary.showsFailed -> AidenUnifiedInboxRowState.FAILED
            summary.unread -> AidenUnifiedInboxRowState.READY
            else -> AidenUnifiedInboxRowState.IDLE
        }
    }

    /** When a chat was marked Done, while that holds: idle and nothing newer since. */
    fun doneAt(summary: AidenChatSummary): Instant? {
        if (summary.displayRowState != AidenChatRowState.IDLE) return null
        val doneAt = summary.doneAt ?: return null
        val signals = AidenInbox.Signals.of(summary, isOpen = false)
        return doneAt.takeIf { AidenInbox.holdsDone(signals) }
    }

    private fun uniqueBots(bots: List<AidenBotSummary>): List<AidenBotSummary> {
        val seen = HashSet<String>()
        return bots.filter { seen.add(it.id) }
    }
}

/**
 * The chats and Bots Catch Up walks: rows that need the person on connected
 * hosts, in the Inbox's Needs-you order, across every machine. A Bot that
 * needs the person is one of them and opens as the Bot.
 */
class AidenCatchUpQueue(input: List<AidenUnifiedInboxEntry>) {
    private val order: List<AidenUnifiedInboxEntry> = input
        .asSequence()
        .filter { it.isOnline && it.isNeedsYou }
        .distinctBy { it.key }
        .sortedWith(AidenNeedsYouOrder)
        .toList()
    private var index: Int = 0
    private val skipped = LinkedHashSet<String>()

    /** The queue's rows in visit order. */
    val entries: List<AidenUnifiedInboxEntry> get() = order

    /** The row being reviewed, or null once every row was visited. */
    val current: AidenUnifiedInboxEntry? get() = order.getOrNull(index)

    /** Items left to review, including [current]; zero when finished. */
    val remainingCount: Int get() = (order.size - index).coerceAtLeast(0)

    /** Items after [current]. */
    val remainingAfterCurrent: Int get() = (remainingCount - 1).coerceAtLeast(0)

    val totalCount: Int get() = order.size

    val isFinished: Boolean get() = current == null

    val hasNext: Boolean get() = index + 1 < order.size

    val skippedCount: Int get() = skipped.size

    /** Moves to the next row, or null (staying finished) after the last one. */
    fun advance(): AidenUnifiedInboxEntry? {
        if (index < order.size) index += 1
        return current
    }

    /** Skips the current row for now and moves to the next one. */
    fun skip(): AidenUnifiedInboxEntry? {
        current?.let { skipped += it.key }
        return advance()
    }

    /** What ending this run truthfully says: every row walked with none skipped is All caught up. */
    fun finish(): AidenCatchUpEnding =
        if (current == null && skipped.isEmpty()) AidenCatchUpEnding.ALL_CAUGHT_UP else AidenCatchUpEnding.LEFT_EARLY
}

/** What the end of a Catch Up run says. */
enum class AidenCatchUpEnding {
    ALL_CAUGHT_UP,
    LEFT_EARLY
}

internal val AidenNeedsYouOrder: Comparator<AidenUnifiedInboxEntry> =
    compareBy<AidenUnifiedInboxEntry> { it.tier }
        .thenBy { it.sortAt() }
        .thenBy { it.instanceId }
        .thenBy { it.deviceId }
        .thenBy { it.id }

private val AidenNewestFirstOrder: Comparator<AidenUnifiedInboxEntry> =
    compareByDescending<AidenUnifiedInboxEntry> { it.sortAt() }
        .thenBy { it.instanceId }
        .thenBy { it.deviceId }
        .thenBy { it.id }

private val AidenOldestFirstOrder: Comparator<AidenUnifiedInboxEntry> =
    compareBy<AidenUnifiedInboxEntry> { it.sortAt() }
        .thenBy { it.instanceId }
        .thenBy { it.deviceId }
        .thenBy { it.id }

private val AidenDoneNewestFirstOrder: Comparator<AidenUnifiedInboxEntry> =
    compareByDescending<AidenUnifiedInboxEntry> { it.placement?.sortAt ?: it.doneAt ?: it.updatedAt }
        .thenBy { it.instanceId }
        .thenBy { it.deviceId }
        .thenBy { it.id }

private fun AidenUnifiedInboxEntry.sortAt(): Instant = placement?.sortAt ?: updatedAt
