package sbtbiswas.AidenOnTheGo.models

import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineFinish
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineKind
import java.time.Duration
import java.time.Instant
import java.time.ZoneId
import java.time.ZonedDateTime
import java.util.Locale
import kotlin.math.abs

/**
 * Localized copy Home's greeting, status line and "From your Bots" digest read.
 *
 * Defaults mirror the iOS copy so pure JVM tests and previews need no resources. The
 * screen builds one from `strings_home_v3.xml` through `rememberAidenHomeDigestCopy()`.
 */
data class AidenHomeDigestCopy(
    val goodMorning: String = "Good morning",
    val goodAfternoon: String = "Good afternoon",
    val goodEvening: String = "Good evening",
    val hello: String = "Hello",
    val greetingWithNameFormat: String = "%1\$s, %2\$s",
    val unpairedSubtitle: String = "No computers paired",
    val allQuiet: String = "All quiet",
    val connectedOne: String = "1 computer connected",
    val connectedManyFormat: String = "%1\$d computers connected",
    val needsYouOne: String = "1 Bot needs you",
    val needsYouManyFormat: String = "%1\$d Bots need you",
    val chatNeedsYouOne: String = "1 chat needs you",
    val chatNeedsYouManyFormat: String = "%1\$d chats need you",
    val needsYouOneThing: String = "1 thing needs you",
    val needsYouManyThingsFormat: String = "%1\$d things need you",
    val waitingForYou: String = "Waiting for you",
    val interrupted: String = "Interrupted",
    val needsModel: String = "Needs an AI model",
    val working: String = "Working",
    val needsYou: String = "Needs you",
    val failed: String = "Failed",
    val update: String = "",
    val justNow: String = "just now",
    val minutesAgoFormat: String = "%1\$dm ago",
    val hoursAgoFormat: String = "%1\$dh ago",
    val daysAgoFormat: String = "%1\$dd ago",
    val starterAsk: String = "Ask anything…",
    val starterBuild: String = "Let’s build…",
    val starterPlan: String = "Plan something…",
    val starterStartTask: String = "Start a task…"
)

/**
 * One paired computer as Home and the Run-On sheet see it. The visual kind/finish come
 * from the shared machine pixel-art model; online means the computer answered this session.
 */
data class AidenHomeMachineSummary(
    val instanceId: String,
    val name: String,
    val isOnline: Boolean,
    val isRevoked: Boolean = false,
    val keepAwakeActive: Boolean = false,
    val activeRuns: Int = 0,
    val machineKind: AidenMachineKind = AidenMachineKind.IMAC,
    val machineFinish: AidenMachineFinish = AidenMachineFinish.SILVER
) {
    /** The computer can take work now: reachable and still paired. */
    val isConnected: Boolean get() = isOnline && !isRevoked
}

/** Priority kind of a Bot's "From your Bots" row, matching iOS `AidenHomeDigest.Row.Status`. */
enum class AidenHomeDigestStatus { NEEDS_YOU, FAILED, WORKING, UPDATE }

/** One Bot's row in Home's "From your Bots" digest. */
data class AidenHomeBotDigestItem(
    val instanceId: String,
    val machineName: String,
    val botId: String,
    val botName: String,
    val avatar: AidenBotAvatarView,
    val summaryText: String,
    val statusLabel: String,
    val statusKind: AidenHomeDigestStatus,
    val relativeTime: String,
    val unread: Boolean,
    val needsYou: Boolean
) {
    /** Host-scoped, so two computers' Bots with the same id never collide. */
    val id: String get() = "$instanceId\u001f$botId"
}

/** One running chat or Bot surfaced by the floating active-runs accessory. */
data class AidenHomeActiveRunItem(
    val instanceId: String,
    val machineName: String,
    val chatId: String,
    val title: String,
    val statusText: String,
    val isBot: Boolean,
    val botId: String? = null
)

/** A Bot as Home lists it, with its host machine's name for multi-machine badges. */
data class AidenHomeBotEntry(
    val instanceId: String,
    val bot: AidenBotSummary,
    val machineName: String = ""
)

/** One routine/issue/peer/message notification, tagged with the computer it came from. */
data class AidenHomeFeedEntry(
    val instanceId: String,
    val notification: AidenBotRoutineNotification
)

/** What Home's "From your Bots" section shows, capped at three rows unless [limit] says otherwise. */
data class AidenHomeDigest(
    val rows: List<AidenHomeBotDigestItem> = emptyList(),
    /** How many Bots had something to say before the cap. */
    val total: Int = 0,
    /** When the newest finished run (news or a failure) in any row happened, capped or not. */
    val newestNews: Instant? = null,
    /** How many distinct Bots currently need the person, across every row before the cap. */
    val needsYouCount: Int = 0
) {
    /** The section offers "See all Bots" when the cap hid a row. */
    val hasMore: Boolean get() = total > rows.size

    /** True when a run finished after [date]: the Bots worked while the person was away. */
    fun hasNewSince(date: Instant?): Boolean {
        if (date == null) return false
        val news = newestNews ?: return false
        return news.isAfter(date)
    }

    companion object {
        const val LIMIT = 3
        val NEWS_WINDOW: Duration = Duration.ofHours(24)
        val Empty: AidenHomeDigest = AidenHomeDigest()

        /** Pure digest builder, mirroring iOS `AidenHomeDigest.make`. */
        fun make(
            bots: List<AidenHomeBotEntry>,
            feed: List<AidenHomeFeedEntry>,
            machines: List<AidenHomeMachineSummary> = emptyList(),
            now: Instant = Instant.now(),
            since: Instant? = null,
            limit: Int = LIMIT,
            copy: AidenHomeDigestCopy = AidenHomeDigestCopy()
        ): AidenHomeDigest = AidenHomeDigestBuilder.buildDigest(
            bots = bots,
            feed = feed,
            machines = machines,
            now = now,
            since = since,
            limit = limit,
            copy = copy
        )
    }
}

/** Everything Home's header and digest need from one build pass. */
data class AidenHomeDigestContent(
    val greeting: String,
    val statusSubtitle: String,
    val digest: AidenHomeDigest,
    val starterSuggestions: List<String>,
    val workedWhileAway: Boolean
)

/**
 * Pure Home composition, ported from iOS `AidenHomeDigest.swift`: the greeting,
 * the calm machine/Bot summary line, the prioritized "From your Bots" digest, and
 * the quick-start starter suggestions used by the inline composer.
 */
object AidenHomeDigestBuilder {
    const val DEFAULT_LIMIT = AidenHomeDigest.LIMIT
    const val MAX_NAME_LENGTH = 40
    val NEWS_WINDOW: Duration = AidenHomeDigest.NEWS_WINDOW

    /** "Good morning, Sam" from the local clock and an optional cleaned name. */
    fun greeting(
        now: Instant = Instant.now(),
        name: String? = null,
        zone: ZoneId = ZoneId.systemDefault(),
        copy: AidenHomeDigestCopy = AidenHomeDigestCopy()
    ): String {
        val hour = ZonedDateTime.ofInstant(now, zone).hour
        val salutation = when (hour) {
            in 5..11 -> copy.goodMorning
            in 12..16 -> copy.goodAfternoon
            in 17..21 -> copy.goodEvening
            else -> copy.hello
        }
        val clean = cleanName(name) ?: return salutation
        return format(copy.greetingWithNameFormat, salutation, clean)
    }

    /** A trimmed, single-line, bounded name; null when nothing is left. */
    fun cleanName(raw: String?): String? {
        if (raw == null) return null
        val line = raw.lineSequence().firstOrNull().orEmpty()
        val trimmed = line.trim()
        if (trimmed.isEmpty()) return null
        return if (trimmed.length > MAX_NAME_LENGTH) trimmed.take(MAX_NAME_LENGTH) else trimmed
    }

    /** A host name wins over the local one; either may be absent. */
    fun resolveName(host: String?, local: String?): String? = cleanName(host) ?: cleanName(local)

    /** Open "Needs you" cards, a wait the Mac reports, or a session stopped on the person. */
    fun needsYou(bot: AidenBotSummary): Boolean =
        (bot.issueCount ?: 0) > 0 || bot.needsYou ||
            bot.sessionState == AidenBotSessionState.INTERRUPTED ||
            bot.sessionState == AidenBotSessionState.NEEDS_MODEL

    fun isRunning(bot: AidenBotSummary): Boolean = bot.sessionState == AidenBotSessionState.RUNNING

    /** Why a Bot needs the person, mirroring iOS `AidenBotAttention.reason`. */
    fun attentionReason(
        bot: AidenBotSummary,
        copy: AidenHomeDigestCopy = AidenHomeDigestCopy()
    ): String? {
        val issues = bot.issueCount ?: 0
        if (issues > 0) {
            return if (issues == 1) copy.needsYouOneThing else format(copy.needsYouManyThingsFormat, issues)
        }
        if (bot.needsYou) return copy.waitingForYou
        return when (bot.sessionState) {
            AidenBotSessionState.INTERRUPTED -> copy.interrupted
            AidenBotSessionState.NEEDS_MODEL -> copy.needsModel
            AidenBotSessionState.RUNNING -> copy.working
            else -> null
        }
    }

    fun botNeedsYouLabel(count: Int, copy: AidenHomeDigestCopy): String =
        if (count == 1) copy.needsYouOne else format(copy.needsYouManyFormat, count)

    fun chatNeedsYouLabel(count: Int, copy: AidenHomeDigestCopy): String =
        if (count == 1) copy.chatNeedsYouOne else format(copy.chatNeedsYouManyFormat, count)

    /**
     * Calm status summary: an unpaired shell names no computers, a Bot or chat waiting on
     * the person leads, then connected computers, and otherwise "All quiet".
     */
    fun statusSubtitle(
        machines: List<AidenHomeMachineSummary>,
        needsYouBots: Int = 0,
        waitingChats: Int = 0,
        copy: AidenHomeDigestCopy = AidenHomeDigestCopy()
    ): String {
        if (machines.isEmpty()) return copy.unpairedSubtitle
        if (needsYouBots > 0) return botNeedsYouLabel(needsYouBots, copy)
        if (waitingChats > 0) return chatNeedsYouLabel(waitingChats, copy)
        val connected = machines.count { it.isConnected }
        return when {
            connected == 1 -> copy.connectedOne
            connected > 1 -> format(copy.connectedManyFormat, connected)
            else -> copy.allQuiet
        }
    }

    /** Detail under the "Needs you" callout; empty when nothing waits. */
    fun needsYouDetail(
        waitingChats: Int,
        botNeedsYou: Int,
        copy: AidenHomeDigestCopy = AidenHomeDigestCopy()
    ): String = when {
        waitingChats > 0 -> chatNeedsYouLabel(waitingChats, copy)
        botNeedsYou > 0 -> botNeedsYouLabel(botNeedsYou, copy)
        else -> ""
    }

    /** Short prompts Home offers as quick starts; the first is also the default placeholder. */
    fun starterSuggestions(copy: AidenHomeDigestCopy = AidenHomeDigestCopy()): List<String> =
        listOf(copy.starterAsk, copy.starterBuild, copy.starterPlan, copy.starterStartTask)

    /** A stable starter suggestion for [index], wrapping with a positive index. */
    fun starterAt(index: Int, copy: AidenHomeDigestCopy = AidenHomeDigestCopy()): String {
        val suggestions = starterSuggestions(copy)
        return suggestions[abs(index) % suggestions.size]
    }

    /**
     * The Bots Home shows as sprites: needs-you first, then working, then most recently
     * changed. One machine's Bot never hides another's.
     */
    fun sprites(bots: List<AidenHomeBotEntry>, limit: Int = 3): List<AidenHomeBotEntry> {
        fun rank(bot: AidenBotSummary): Int = when {
            needsYou(bot) -> 0
            isRunning(bot) -> 1
            else -> 2
        }
        val sorted = bots.sortedWith(
            compareBy<AidenHomeBotEntry> { rank(it.bot) }
                .thenByDescending { it.bot.updatedAt }
                .thenBy { it.instanceId }
                .thenBy { it.bot.id }
        )
        return sorted.take(limit.coerceAtLeast(0))
    }

    /**
     * Builds at most [limit] digest rows, prioritized needs-you, failed, working, then
     * newest news. Old finished news makes no row, while what needs you or works always
     * shows. A Bot that needs you and has fresh news shows once, as needing you.
     */
    fun buildDigest(
        bots: List<AidenHomeBotEntry>,
        feed: List<AidenHomeFeedEntry>,
        machines: List<AidenHomeMachineSummary> = emptyList(),
        now: Instant = Instant.now(),
        since: Instant? = null,
        limit: Int = DEFAULT_LIMIT,
        copy: AidenHomeDigestCopy = AidenHomeDigestCopy()
    ): AidenHomeDigest {
        val latest = mutableMapOf<String, AidenBotRoutineNotification>()
        val latestIssue = mutableMapOf<String, AidenBotRoutineNotification>()
        for (entry in feed) {
            val notification = entry.notification
            if (!notification.isIssue && since != null && notification.finishedAt.isBefore(since)) continue
            val key = digestKey(entry.instanceId, notification.botId)
            if (notification.isIssue) {
                val current = latestIssue[key]
                if (current == null || notification.finishedAt.isAfter(current.finishedAt)) {
                    latestIssue[key] = notification
                }
            } else {
                val current = latest[key]
                if (current == null || notification.finishedAt.isAfter(current.finishedAt)) {
                    latest[key] = notification
                }
            }
        }

        val machinesById = machines.associateBy { it.instanceId }
        val seen = mutableSetOf<String>()
        val built = mutableListOf<BuiltRow>()
        var needsYouCount = 0
        for (entry in bots) {
            val key = digestKey(entry.instanceId, entry.bot.id)
            if (!seen.add(key)) continue
            val bot = entry.bot
            if (needsYou(bot)) needsYouCount += 1
            val machineName = machinesById[entry.instanceId]?.name?.takeIf { it.isNotBlank() }
                ?: entry.machineName.takeIf { it.isNotBlank() }
                ?: entry.instanceId
            val row = rowFor(
                entry = entry,
                machineName = machineName,
                issue = latestIssue[key],
                latest = latest[key],
                now = now,
                since = since,
                copy = copy
            ) ?: continue
            built += row
        }

        built.sortWith(
            compareBy<BuiltRow> { statusRank(it.statusKind) }
                .thenByDescending { it.date }
                .thenBy { it.item.id }
        )
        val newestNews = built
            .filter { it.statusKind == AidenHomeDigestStatus.UPDATE || it.statusKind == AidenHomeDigestStatus.FAILED }
            .maxOfOrNull { it.date }
        val capped = built.take(limit.coerceAtLeast(0)).map { it.item }
        return AidenHomeDigest(
            rows = capped,
            total = built.size,
            newestNews = newestNews,
            needsYouCount = needsYouCount
        )
    }

    /** Greeting, calm status line, digest and starter suggestions in one pure build. */
    fun buildHome(
        machines: List<AidenHomeMachineSummary>,
        bots: List<AidenHomeBotEntry>,
        feed: List<AidenHomeFeedEntry> = emptyList(),
        now: Instant = Instant.now(),
        name: String? = null,
        lastVisit: Instant? = null,
        waitingChats: Int = 0,
        zone: ZoneId = ZoneId.systemDefault(),
        limit: Int = DEFAULT_LIMIT,
        copy: AidenHomeDigestCopy = AidenHomeDigestCopy()
    ): AidenHomeDigestContent {
        val digest = buildDigest(
            bots = bots,
            feed = feed,
            machines = machines,
            now = now,
            since = lastVisit,
            limit = limit,
            copy = copy
        )
        return AidenHomeDigestContent(
            greeting = greeting(now, name, zone, copy),
            statusSubtitle = statusSubtitle(machines, digest.needsYouCount, waitingChats, copy),
            digest = digest,
            starterSuggestions = starterSuggestions(copy),
            workedWhileAway = digest.hasNewSince(lastVisit)
        )
    }

    /** "just now", "12m ago", "3h ago", "2d ago" against [now]. */
    fun relativeTime(
        event: Instant,
        now: Instant,
        copy: AidenHomeDigestCopy = AidenHomeDigestCopy()
    ): String {
        val seconds = Duration.between(event, now).seconds.coerceAtLeast(0)
        return when {
            seconds < 60 -> copy.justNow
            seconds < 3_600 -> format(copy.minutesAgoFormat, (seconds / 60).toInt())
            seconds < 86_400 -> format(copy.hoursAgoFormat, (seconds / 3_600).toInt())
            else -> format(copy.daysAgoFormat, (seconds / 86_400).toInt())
        }
    }

    private data class BuiltRow(
        val item: AidenHomeBotDigestItem,
        val statusKind: AidenHomeDigestStatus,
        val date: Instant
    )

    private fun rowFor(
        entry: AidenHomeBotEntry,
        machineName: String,
        issue: AidenBotRoutineNotification?,
        latest: AidenBotRoutineNotification?,
        now: Instant,
        since: Instant?,
        copy: AidenHomeDigestCopy
    ): BuiltRow? {
        val bot = entry.bot
        if (needsYou(bot)) {
            val issueForTitle = if ((bot.issueCount ?: 0) > 0) issue else null
            val title = issueForTitle?.routineName ?: attentionReason(bot, copy) ?: copy.needsYou
            val preview = issueForTitle?.preview.orEmpty()
            val date = latestOf(issueForTitle?.finishedAt, bot.updatedAt) ?: bot.updatedAt
            return builtRow(
                entry = entry,
                machineName = machineName,
                title = title,
                preview = preview,
                statusKind = AidenHomeDigestStatus.NEEDS_YOU,
                statusLabel = copy.needsYou,
                needsYou = true,
                unread = false,
                date = date,
                now = now,
                copy = copy
            )
        }
        if (isRunning(bot)) {
            val title = latest?.routineName ?: copy.working
            val preview = latest?.preview.orEmpty()
            val date = latestOf(latest?.finishedAt, bot.updatedAt) ?: bot.updatedAt
            return builtRow(
                entry = entry,
                machineName = machineName,
                title = title,
                preview = preview,
                statusKind = AidenHomeDigestStatus.WORKING,
                statusLabel = copy.working,
                needsYou = false,
                unread = false,
                date = date,
                now = now,
                copy = copy
            )
        }
        if (latest == null) return null
        val failed = latest.status == AidenBotRoutineNotificationStatus.FAILED
        val date = latest.finishedAt
        return builtRow(
            entry = entry,
            machineName = machineName,
            title = latest.routineName,
            preview = latest.preview,
            statusKind = if (failed) AidenHomeDigestStatus.FAILED else AidenHomeDigestStatus.UPDATE,
            statusLabel = if (failed) copy.failed else copy.update,
            needsYou = false,
            unread = since == null || date.isAfter(since),
            date = date,
            now = now,
            copy = copy
        )
    }

    private fun builtRow(
        entry: AidenHomeBotEntry,
        machineName: String,
        title: String,
        preview: String,
        statusKind: AidenHomeDigestStatus,
        statusLabel: String,
        needsYou: Boolean,
        unread: Boolean,
        date: Instant,
        now: Instant,
        copy: AidenHomeDigestCopy
    ): BuiltRow = BuiltRow(
        item = AidenHomeBotDigestItem(
            instanceId = entry.instanceId,
            machineName = machineName,
            botId = entry.bot.id,
            botName = entry.bot.name,
            avatar = entry.bot.avatar,
            summaryText = combineSummary(title, preview),
            statusLabel = statusLabel,
            statusKind = statusKind,
            relativeTime = relativeTime(date, now, copy),
            unread = unread,
            needsYou = needsYou
        ),
        statusKind = statusKind,
        date = date
    )

    private fun combineSummary(title: String, preview: String): String {
        val cleanTitle = title.trim()
        val cleanPreview = preview.trim()
        return when {
            cleanPreview.isEmpty() -> cleanTitle
            cleanTitle.isEmpty() -> cleanPreview
            cleanPreview.equals(cleanTitle, ignoreCase = true) -> cleanTitle
            else -> "$cleanTitle · $cleanPreview"
        }
    }

    private fun statusRank(status: AidenHomeDigestStatus): Int = when (status) {
        AidenHomeDigestStatus.NEEDS_YOU -> 0
        AidenHomeDigestStatus.FAILED -> 1
        AidenHomeDigestStatus.WORKING -> 2
        AidenHomeDigestStatus.UPDATE -> 3
    }

    private fun digestKey(instanceId: String, botId: String): String = "$instanceId\u001f$botId"

    private fun latestOf(vararg instants: Instant?): Instant? = instants.filterNotNull().maxOrNull()

    private fun format(template: String, vararg args: Any): String =
        String.format(Locale.ROOT, template, *args)
}
