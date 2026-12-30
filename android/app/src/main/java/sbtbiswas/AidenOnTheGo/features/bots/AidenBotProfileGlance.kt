package sbtbiswas.AidenOnTheGo.features.bots

import androidx.annotation.StringRes
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Apps
import androidx.compose.material.icons.filled.CalendarMonth
import androidx.compose.material.icons.filled.Checklist
import androidx.compose.material.icons.filled.Code
import androidx.compose.material.icons.filled.Description
import androidx.compose.material.icons.filled.Email
import androidx.compose.material.icons.filled.Extension
import androidx.compose.material.icons.filled.Folder
import androidx.compose.material.icons.filled.Forum
import androidx.compose.material.icons.filled.Language
import androidx.compose.material.icons.filled.Person
import androidx.compose.material.icons.filled.TaskAlt
import androidx.compose.material.icons.filled.Terminal
import androidx.compose.material.icons.outlined.ChatBubbleOutline
import androidx.compose.material.icons.outlined.GraphicEq
import androidx.compose.material.icons.outlined.PauseCircle
import androidx.compose.material.icons.outlined.PlayCircle
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.config.AidenPalette
import sbtbiswas.AidenOnTheGo.features.remote.AidenRemoteCoordinator
import sbtbiswas.AidenOnTheGo.models.AidenBotAccessMode
import sbtbiswas.AidenOnTheGo.models.AidenBotAccessView
import sbtbiswas.AidenOnTheGo.models.AidenBotAvatarColor
import sbtbiswas.AidenOnTheGo.models.AidenBotCapabilityCatalog
import sbtbiswas.AidenOnTheGo.models.AidenBotDetail
import sbtbiswas.AidenOnTheGo.models.AidenBotFileScopeKind
import sbtbiswas.AidenOnTheGo.models.AidenBotList
import sbtbiswas.AidenOnTheGo.models.AidenBotMemory
import sbtbiswas.AidenOnTheGo.models.AidenBotMemoryEntry
import sbtbiswas.AidenOnTheGo.models.AidenBotRoutineSchedule
import sbtbiswas.AidenOnTheGo.models.AidenBotSessionEntry
import sbtbiswas.AidenOnTheGo.models.AidenBotSessionState
import sbtbiswas.AidenOnTheGo.models.AidenBotSummary
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSkeletonBlock
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenUi
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.util.Locale

/** The soft wash a Bot's colour lays over the page behind its header and hatch screen. */
fun aidenBotWashColor(color: AidenBotAvatarColor, palette: AidenPalette): Color {
    val tint = String.format(Locale.US, "#%06X", AidenBotAvatarColors.rgb(color))
    var strength = if (palette.isDark) 0.18f else 0.24f
    while (strength > 0f) {
        val mixed = AidenPalette.mixHex(palette.canvasHex, tint, strength)
        if (AidenPalette.contrastRatio(palette.foregroundHex, mixed) >= 4.5 &&
            AidenPalette.contrastRatio(palette.secondaryHex, mixed) >= 3.0
        ) {
            return AidenPalette.hexToColor(mixed)
        }
        strength -= 0.02f
    }
    return palette.canvas
}

/**
 * Secondary text ink over a tinted Bot tile [wash], nudged toward the theme foreground just far
 * enough to hold >= 4.5:1 WCAG AA contrast (matching iOS `AidenBotTileColors.readable`).
 */
fun aidenBotTileSecondaryColor(wash: Color, palette: AidenPalette): Color =
    aidenReadableInk(
        ink = palette.secondary,
        toward = palette.foreground,
        on = listOf(wash),
        ratio = 4.5f
    )

/** One of the profile's one-tap tiles. */
enum class AidenBotGlanceAction(val symbol: String, @param:StringRes val titleRes: Int) {
    CHAT("bubble.left", R.string.bot_glance_action_chat),
    VOICE("waveform", R.string.bot_glance_action_voice),
    PAUSE("hand.raised", R.string.bot_glance_action_pause),
    RESUME("play.circle", R.string.bot_glance_action_resume)
}

enum class AidenBotCapabilityAccess(@param:StringRes val titleRes: Int) {
    ALLOWED(R.string.bot_capability_allowed),
    ASKS_FIRST(R.string.bot_capability_asks_first),
    OFF(R.string.bot_capability_off)
}

data class AidenBotCapabilityItem(
    val id: String,
    val symbol: String,
    val title: String,
    /** Nil when the page doesn't know whether it asks first: the row shows the name alone. */
    val access: AidenBotCapabilityAccess? = null
)

/** What the memory card's row says beside its chips. */
sealed class AidenBotMemoryStatus {
    /** Not read yet, or the read failed; the row just opens the memory. */
    data object UNKNOWN : AidenBotMemoryStatus()

    /** The Mac has memory for this Bot but couldn't read it, which isn't the same as nothing. */
    data object UNREADABLE : AidenBotMemoryStatus()

    /** Read, and nothing is in it. */
    data object EMPTY : AidenBotMemoryStatus()

    /** Read, with chips shown and [more] beyond them. */
    data class REMEMBERS(val more: Int) : AidenBotMemoryStatus()
}

/** Relative age used by Bot recency lines: "just now", "4m ago", "2h ago". */
fun aidenBotRelativeAgo(
    from: Instant,
    now: Instant,
    justNow: String = "just now",
    minutesAgoFormat: String = "%1\$dm ago",
    hoursAgoFormat: String = "%1\$dh ago",
    daysAgoFormat: String = "%1\$dd ago",
    locale: Locale = Locale.getDefault()
): String {
    val seconds = maxOf(0L, java.time.Duration.between(from, now).seconds)
    if (seconds < 60L) return justNow
    val minutes = seconds / 60L
    if (minutes < 60L) return String.format(locale, minutesAgoFormat, minutes)
    val hours = minutes / 60L
    if (hours < 24L) return String.format(locale, hoursAgoFormat, hours)
    return String.format(locale, daysAgoFormat, hours / 24L)
}

/**
 * What a Bot profile shows at a glance, worked out from what the Mac sent: the line under the
 * name, the quick actions, the memory chips, what the Bot can use, and each routine's symbol.
 * Pure, so it can be tested without a Mac or a view.
 */
object AidenBotProfileGlance {
    private const val WORKING_WORD = "Working"

    /** "Runs on Studio Mac", led by what the Bot is doing when worth a word and its last active time. */
    fun headerLine(
        machineName: String?,
        sessionState: AidenBotSessionState?,
        paused: Boolean,
        lastActive: Instant?,
        now: Instant,
        locale: Locale = Locale.getDefault(),
        pausedWord: String = "Paused",
        workingWord: String = WORKING_WORD,
        needsModelWord: String = "Needs a model",
        unavailableWord: String = "Unavailable",
        runsOnFormat: String = "Runs on %1\$s",
        activeAgoFormat: String = "active %1\$s",
        justNow: String = "just now",
        minutesAgoFormat: String = "%1\$dm ago",
        hoursAgoFormat: String = "%1\$dh ago",
        daysAgoFormat: String = "%1\$dd ago"
    ): String? {
        val parts = mutableListOf<String>()
        val status = statusWord(sessionState, paused, pausedWord, workingWord, needsModelWord, unavailableWord)
        if (status != null) parts += status
        val machine = machineName?.trim().orEmpty()
        if (machine.isNotEmpty()) parts += String.format(locale, runsOnFormat, machine)
        // A Bot at work is active now; a time would only repeat that.
        if (lastActive != null && status != workingWord) {
            val ago = aidenBotRelativeAgo(minOf(lastActive, now), now, justNow, minutesAgoFormat, hoursAgoFormat, daysAgoFormat, locale)
            parts += String.format(locale, activeAgoFormat, ago)
        }
        return if (parts.isEmpty()) null else parts.joinToString(" · ")
    }

    /**
     * The newest time the chat itself saw the Bot at work: a message either way, a turn that
     * failed, or a memory save.
     */
    fun lastActivity(entries: List<AidenBotSessionEntry>): Instant? =
        entries.mapNotNull { entry ->
            when (entry) {
                is AidenBotSessionEntry.Message -> entry.createdAt
                is AidenBotSessionEntry.FailedTurn -> entry.createdAt
                is AidenBotSessionEntry.MemoryUpdate -> entry.createdAt
                else -> null
            }
        }.maxOrNull()

    /**
     * When the header says the Bot was last active after a pull to refresh: the fresh Bot list's
     * time for this Bot when it is newer than what the page already shows.
     */
    fun lastActive(shown: AidenBotSummary, refreshed: AidenBotList): Instant? {
        val listed = refreshed.bots.firstOrNull { it.id == shown.id }
        return shown.lastActiveAtLeast(listed?.lastActiveAt).lastActiveAt
    }

    private fun statusWord(
        sessionState: AidenBotSessionState?,
        paused: Boolean,
        pausedWord: String,
        workingWord: String,
        needsModelWord: String,
        unavailableWord: String
    ): String? {
        if (paused || sessionState == AidenBotSessionState.PAUSED) return pausedWord
        return when (sessionState) {
            AidenBotSessionState.RUNNING -> workingWord
            AidenBotSessionState.NEEDS_MODEL -> needsModelWord
            AidenBotSessionState.UNAVAILABLE -> unavailableWord
            AidenBotSessionState.IDLE, AidenBotSessionState.INTERRUPTED, AidenBotSessionState.PAUSED, null -> null
        }
    }

    /** Chat always; Voice when offered; Pause or Resume when the Mac takes it. */
    fun actions(offersVoice: Boolean, canPause: Boolean, paused: Boolean): List<AidenBotGlanceAction> {
        val actions = mutableListOf(AidenBotGlanceAction.CHAT)
        if (offersVoice) actions += AidenBotGlanceAction.VOICE
        if (canPause) actions += if (paused) AidenBotGlanceAction.RESUME else AidenBotGlanceAction.PAUSE
        return actions
    }

    /** The memory chips: what the Bot knows about the person first, then its own notes. */
    fun memoryChips(memory: AidenBotMemory?, limit: Int = 3): Pair<List<AidenBotMemoryEntry>, Int> {
        if (memory == null || !memory.readable) return emptyList<AidenBotMemoryEntry>() to 0
        val all = (memory.user.entries + memory.memory.entries)
            .filter { it.text.trim().isNotEmpty() }
        val shown = all.take(maxOf(limit, 0))
        return shown to (all.size - shown.size)
    }

    fun memoryStatus(memory: AidenBotMemory?, limit: Int = 3): AidenBotMemoryStatus {
        if (memory == null) return AidenBotMemoryStatus.UNKNOWN
        if (!memory.readable) return AidenBotMemoryStatus.UNREADABLE
        val glance = memoryChips(memory, limit)
        return if (glance.first.isEmpty()) AidenBotMemoryStatus.EMPTY else AidenBotMemoryStatus.REMEMBERS(glance.second)
    }

    /** What the Bot may reach, by name, from its access and the Mac's catalog. */
    fun canUseItems(
        access: AidenBotAccessView,
        catalog: AidenBotCapabilityCatalog,
        shellLabel: String = "Shell"
    ): List<AidenBotCapabilityItem> {
        val custom = if (access.accessMode == AidenBotAccessMode.CUSTOM) access.custom else null
        if (access.accessMode == AidenBotAccessMode.CUSTOM && custom == null) return emptyList()
        fun chosen(id: String, ids: List<String>?): Boolean = ids?.contains(id) ?: true

        val items = mutableListOf<AidenBotCapabilityItem>()
        for (option in catalog.connections) {
            if (option.available && chosen(option.id, custom?.connectionIds)) {
                items += AidenBotCapabilityItem(option.id, symbolForLabel(option.label, option.id), option.label, access = null)
            }
        }
        for (option in catalog.otherCapabilities) {
            if (option.available && chosen(option.id, custom?.otherCapabilityIds)) {
                items += AidenBotCapabilityItem(option.id, symbolForLabel(option.label, option.id), option.label, access = null)
            }
        }
        if (catalog.skillsEnabled) {
            for (option in catalog.skills) {
                if (option.available && chosen(option.id, custom?.skillIds)) {
                    items += AidenBotCapabilityItem(option.id, symbolForLabel(option.label, option.id), option.label, access = null)
                }
            }
        }
        if (catalog.shellAvailable && (custom?.shellEnabled ?: true)) {
            items += AidenBotCapabilityItem("shell", "terminal", shellLabel, access = null)
        }
        for (scope in catalog.fileScopes) {
            if (scope.available && chosen(scope.id, custom?.fileScopeIds)) {
                items += AidenBotCapabilityItem(scope.id, fileScopeSymbol(scope.kind), scope.label, access = null)
            }
        }
        return items
    }

    /** A symbol name for a connection, skill or capability, from the words in its name. */
    fun symbolForLabel(label: String, id: String): String {
        val words = "$label $id".lowercase()
        val known = listOf(
            "reminder" to "checklist", "calendar" to "calendar", "mail" to "envelope", "email" to "envelope",
            "message" to "message", "note" to "note.text", "contact" to "person.crop.circle",
            "photo" to "photo", "music" to "music.note", "map" to "map", "web" to "globe", "browser" to "globe",
            "github" to "chevron.left.forwardslash.chevron.right", "slack" to "number", "drive" to "externaldrive"
        )
        return known.firstOrNull { words.contains(it.first) }?.second ?: "puzzlepiece.extension"
    }

    private fun fileScopeSymbol(kind: AidenBotFileScopeKind): String = when (kind) {
        AidenBotFileScopeKind.FULL_MAC -> "desktopcomputer"
        AidenBotFileScopeKind.BOT_HOME -> "folder"
        AidenBotFileScopeKind.APPROVED_LOCATION -> "folder.badge.person.crop"
    }

    /** A routine row's symbol, from how often it runs. */
    fun routineSymbol(schedule: AidenBotRoutineSchedule?): String = when (schedule) {
        is AidenBotRoutineSchedule.Once -> "calendar"
        is AidenBotRoutineSchedule.Daily -> if (isMorning(schedule.time)) "sun.max" else "clock"
        is AidenBotRoutineSchedule.Weekdays -> "briefcase"
        is AidenBotRoutineSchedule.Weekly -> "calendar"
        is AidenBotRoutineSchedule.Monthly -> "calendar.badge.clock"
        null -> "clock"
    }

    private fun isMorning(time: String): Boolean {
        val hour = time.substringBefore(':').toIntOrNull() ?: return false
        return hour in 5..11
    }
}

/** This summary, last active no earlier than [date]. */
fun AidenBotSummary.lastActiveAtLeast(date: Instant?): AidenBotSummary {
    if (date == null || (lastActiveAt != null && !date.isAfter(lastActiveAt))) return this
    return copy(lastActiveAt = date)
}

/** A summary from a Bot's detail, lending the same Bot's list recency when there is one. */
fun aidenBotSummaryFromDetail(detail: AidenBotDetail, listed: AidenBotSummary? = null): AidenBotSummary {
    val recency = listed?.takeIf { it.id == detail.id }
    return AidenBotSummary(
        id = detail.id,
        name = detail.name,
        purpose = detail.purpose,
        avatar = detail.avatar,
        health = detail.health,
        sessionState = detail.sessionState,
        paused = detail.paused,
        issueCount = detail.issueCount,
        createdAt = detail.createdAt,
        updatedAt = detail.updatedAt,
        revision = detail.revision,
        needsYou = false,
        lastActiveAt = recency?.lastActiveAt,
        lastTurnEnd = recency?.lastTurnEnd
    )
}

/** What the top of a Bot's chat says before anyone has typed. */
object AidenBotIntroCopy {
    /** "Runs on Studio Mac · Remembers what you tell it"; nil when neither is known. */
    fun subtitle(
        machine: String?,
        remembers: Boolean,
        runsOnFormat: String = "Runs on %1\$s",
        remembersText: String = "Remembers what you tell it",
        locale: Locale = Locale.getDefault()
    ): String? {
        val parts = mutableListOf<String>()
        val name = machine?.trim().orEmpty()
        if (name.isNotEmpty()) parts += String.format(locale, runsOnFormat, name)
        if (remembers) parts += remembersText
        return if (parts.isEmpty()) null else parts.joinToString(" · ")
    }

    /** "Today 9:41 AM", "Yesterday 9:41 AM", "Nov 20, 9:41 AM", or with the year when another year. */
    fun timestamp(
        date: Instant,
        now: Instant,
        zone: ZoneId = ZoneId.systemDefault(),
        locale: Locale = Locale.getDefault(),
        todayFormat: String = "Today %1\$s",
        yesterdayFormat: String = "Yesterday %1\$s",
        dateTimeFormat: String = "%1\$s, %2\$s"
    ): String {
        val clockFormatter = DateTimeFormatter.ofPattern("h:mm a", locale).withZone(zone)
        val clock = clockFormatter.format(date)
        val day = date.atZone(zone).toLocalDate()
        val today = now.atZone(zone).toLocalDate()
        if (day == today) return String.format(locale, todayFormat, clock)
        if (day == today.minusDays(1)) return String.format(locale, yesterdayFormat, clock)
        val dayFormatter = DateTimeFormatter.ofPattern(if (day.year == today.year) "MMM d" else "MMM d, yyyy", locale)
        return String.format(locale, dateTimeFormat, dayFormatter.format(day), clock)
    }

    /** When the conversation began: its first message's time. */
    fun startedAt(entries: List<AidenBotSessionEntry>): Instant? {
        for (entry in entries) {
            if (entry is AidenBotSessionEntry.Message && entry.createdAt != null) return entry.createdAt
        }
        return null
    }

    /** The composer's resting line: "Message Meal Planner". */
    fun composerPlaceholder(
        name: String?,
        message: String = "Message",
        namedFormat: String = "Message %1\$s",
        locale: Locale = Locale.getDefault()
    ): String {
        val trimmed = name?.trim().orEmpty()
        return if (trimmed.isEmpty()) message else String.format(locale, namedFormat, trimmed)
    }
}

/** The line under the bar's face and name at the top of a Bot's chat. */
@Composable
fun AidenBotIntroHeader(
    subtitle: String?,
    startedAt: Instant?,
    modifier: Modifier = Modifier
) {
    if (subtitle == null && startedAt == null) return
    val palette = AidenTheme.palette
    val todayFormat = stringResource(R.string.bot_intro_today)
    val yesterdayFormat = stringResource(R.string.bot_intro_yesterday)
    val dateTimeFormat = stringResource(R.string.bot_intro_datetime)
    var now by remember { mutableStateOf(Instant.now()) }
    LaunchedEffect(startedAt) {
        if (startedAt == null) return@LaunchedEffect
        while (true) {
            delay(60_000)
            now = Instant.now()
        }
    }
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(4.dp),
        modifier = modifier
            .fillMaxWidth()
            .padding(horizontal = 16.dp, vertical = 4.dp)
            .testTag("bot-intro-header")
            .semantics(mergeDescendants = true) {}
    ) {
        if (subtitle != null) {
            Text(
                text = subtitle,
                style = MaterialTheme.typography.bodySmall,
                color = palette.secondary,
                textAlign = TextAlign.Center
            )
        }
        if (startedAt != null) {
            Text(
                text = AidenBotIntroCopy.timestamp(
                    startedAt,
                    now,
                    todayFormat = todayFormat,
                    yesterdayFormat = yesterdayFormat,
                    dateTimeFormat = dateTimeFormat
                ),
                style = MaterialTheme.typography.bodySmall,
                color = palette.secondary,
                textAlign = TextAlign.Center
            )
        }
    }
}

/** The top of a Bot's profile overview: avatar, name and the glance line. */
@Composable
fun AidenBotProfileGlanceHeader(
    avatar: sbtbiswas.AidenOnTheGo.models.AidenBotAvatarView,
    name: String,
    line: String?,
    modifier: Modifier = Modifier,
    coordinator: AidenRemoteCoordinator? = null,
    botId: String = "",
    state: AidenBotAvatarState? = null,
    onAvatarClick: (() -> Unit)? = null,
    avatarClickLabel: String? = null,
    avatarOverlay: (@Composable BoxScope.() -> Unit)? = null
) {
    val palette = AidenTheme.palette
    val wash = aidenBotWashColor(aidenBotAvatarPresentation(avatar.semantic).color, palette)
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(10.dp),
        modifier = modifier
            .fillMaxWidth()
            .background(Brush.verticalGradient(listOf(wash, palette.canvas)))
            .padding(horizontal = 20.dp, vertical = 18.dp)
    ) {
        Box(contentAlignment = Alignment.BottomEnd) {
            val avatarModifier = if (onAvatarClick != null) {
                Modifier.clip(CircleShape).clickable(onClickLabel = avatarClickLabel, onClick = onAvatarClick)
            } else {
                Modifier
            }
            Box(modifier = avatarModifier) {
                if (coordinator != null) {
                    AidenBotCanonicalAvatarView(
                        avatar = avatar,
                        botId = botId.ifEmpty { name },
                        coordinator = coordinator,
                        name = name,
                        size = 96.dp,
                        state = state
                    )
                } else {
                    AidenBotSemanticAvatarView(
                        avatar = avatar.semantic,
                        name = name,
                        size = 96.dp,
                        state = state
                    )
                }
            }
            avatarOverlay?.invoke(this)
        }
        Text(
            text = name,
            style = MaterialTheme.typography.headlineSmall,
            fontWeight = FontWeight.Bold,
            color = palette.foreground,
            textAlign = TextAlign.Center,
            maxLines = 2,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.clearAndSetSemantics {
                contentDescription = name
                heading()
            }
        )
        if (!line.isNullOrBlank()) {
            Text(
                text = line,
                style = MaterialTheme.typography.bodyMedium,
                color = palette.secondary,
                textAlign = TextAlign.Center
            )
        }
    }
}

/** The memory chips: what the Bot remembers at a glance, with a row to manage it. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun AidenBotMemoryChipsCard(
    memory: AidenBotMemory?,
    onManage: (() -> Unit)?,
    modifier: Modifier = Modifier,
    isLoading: Boolean = false
) {
    val palette = AidenTheme.palette
    val glance = AidenBotProfileGlance.memoryChips(memory)
    val status = AidenBotProfileGlance.memoryStatus(memory)
    val manageTitle = stringResource(
        if (status == AidenBotMemoryStatus.EMPTY) R.string.bot_glance_memory_empty_title else R.string.bot_glance_memory_manage
    )
    val rememberedTotal = glance.first.size + glance.second
    val rememberedDescription = if (rememberedTotal > 0) {
        pluralStringResource(R.plurals.bot_memory_count, rememberedTotal, rememberedTotal)
    } else null
    val accessory = when (status) {
        AidenBotMemoryStatus.UNREADABLE -> stringResource(R.string.bot_memory_count_unreadable)
        is AidenBotMemoryStatus.REMEMBERS -> if (status.more > 0) {
            pluralStringResource(R.plurals.bot_glance_more_count, status.more, status.more)
        } else null
        else -> null
    }
    Column(modifier = modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(
            text = stringResource(R.string.bot_memory_title),
            style = MaterialTheme.typography.titleSmall,
            fontWeight = FontWeight.SemiBold,
            color = palette.secondary,
            modifier = Modifier.padding(horizontal = 4.dp)
        )
        Surface(color = palette.raised, shape = MaterialTheme.shapes.large, modifier = Modifier.fillMaxWidth()) {
            Column {
                when {
                    isLoading && memory == null -> AidenSkeletonBlock(height = 16.dp, modifier = Modifier.padding(16.dp))
                    glance.first.isNotEmpty() -> FlowRow(
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalArrangement = Arrangement.spacedBy(8.dp),
                        modifier = Modifier.fillMaxWidth().padding(16.dp).semantics {
                            if (rememberedDescription != null) contentDescription = rememberedDescription
                        }
                    ) {
                        glance.first.forEach { entry ->
                            Text(
                                text = entry.text,
                                style = MaterialTheme.typography.bodySmall,
                                color = palette.foreground,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                                modifier = Modifier
                                    .background(palette.foreground.copy(alpha = .06f), RoundedCornerShape(50))
                                    .padding(horizontal = 12.dp, vertical = 6.dp)
                            )
                        }
                    }
                    else -> Spacer(Modifier.size(4.dp))
                }
                if (onManage != null) {
                    Surface(
                        onClick = onManage,
                        color = palette.raised,
                        shape = MaterialTheme.shapes.large,
                        modifier = Modifier.fillMaxWidth()
                    ) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            modifier = Modifier.heightIn(min = AidenUi.MinimumTouchTarget).padding(horizontal = 16.dp)
                        ) {
                            Icon(Icons.Default.Description, contentDescription = null, tint = palette.secondary, modifier = Modifier.size(18.dp))
                            Spacer(Modifier.width(12.dp))
                            Text(manageTitle, style = MaterialTheme.typography.bodyMedium, color = palette.foreground, modifier = Modifier.weight(1f))
                            accessory?.let { Text(it, style = MaterialTheme.typography.bodySmall, color = palette.secondary) }
                        }
                    }
                } else {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        modifier = Modifier.heightIn(min = 44.dp).padding(horizontal = 16.dp)
                    ) {
                        Text(manageTitle, style = MaterialTheme.typography.bodyMedium, color = palette.foreground, modifier = Modifier.weight(1f))
                        accessory?.let { Text(it, style = MaterialTheme.typography.bodySmall, color = palette.secondary) }
                    }
                }
            }
        }
    }
}

/** "Can use": the Bot's tools and what it may reach, from its access and the Mac's catalog. */
@Composable
fun AidenBotCanUseCard(
    items: List<AidenBotCapabilityItem>,
    modifier: Modifier = Modifier,
    limit: Int = 4,
    onManage: (() -> Unit)? = null,
    isLoading: Boolean = false
) {
    val palette = AidenTheme.palette
    val shown = items.take(maxOf(limit, 0))
    val hidden = items.size - shown.size
    Column(modifier = modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(
            text = stringResource(R.string.bot_glance_can_use_title),
            style = MaterialTheme.typography.titleSmall,
            fontWeight = FontWeight.SemiBold,
            color = palette.secondary,
            modifier = Modifier.padding(horizontal = 4.dp)
        )
        Surface(color = palette.raised, shape = MaterialTheme.shapes.large, modifier = Modifier.fillMaxWidth()) {
            Column {
                when {
                    isLoading && items.isEmpty() -> AidenSkeletonBlock(height = 16.dp, modifier = Modifier.padding(16.dp))
                    items.isEmpty() -> {
                        Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.padding(16.dp)) {
                            Icon(Icons.Default.Extension, contentDescription = null, tint = palette.secondary, modifier = Modifier.size(18.dp))
                            Spacer(Modifier.width(12.dp))
                            Column {
                                Text(stringResource(R.string.bot_memory_count_empty), style = MaterialTheme.typography.bodyMedium, color = palette.foreground)
                                Text(stringResource(R.string.bot_glance_can_use_empty_body), style = MaterialTheme.typography.bodySmall, color = palette.secondary)
                            }
                        }
                    }
                }
                if (!isLoading || items.isNotEmpty()) {
                    shown.forEach { item ->
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            modifier = Modifier.fillMaxWidth().heightIn(min = 48.dp).padding(horizontal = 16.dp)
                        ) {
                            Icon(aidenBotCapabilityIcon(item.symbol), contentDescription = null, tint = palette.secondary, modifier = Modifier.size(18.dp))
                            Spacer(Modifier.width(12.dp))
                            Text(item.title, style = MaterialTheme.typography.bodyMedium, color = palette.foreground, modifier = Modifier.weight(1f))
                            item.access?.let { access ->
                                Text(stringResource(access.titleRes), style = MaterialTheme.typography.bodySmall, color = palette.secondary)
                            }
                        }
                    }
                }
                if (onManage != null) {
                    Surface(
                        onClick = onManage,
                        color = palette.raised,
                        shape = MaterialTheme.shapes.large,
                        modifier = Modifier.fillMaxWidth()
                    ) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            modifier = Modifier.heightIn(min = AidenUi.MinimumTouchTarget).padding(horizontal = 16.dp)
                        ) {
                            Text(stringResource(R.string.bot_glance_manage), style = MaterialTheme.typography.bodyMedium, color = palette.foreground, modifier = Modifier.weight(1f))
                            if (hidden > 0) {
                                Text(pluralStringResource(R.plurals.bot_glance_more_count, hidden, hidden), style = MaterialTheme.typography.bodySmall, color = palette.secondary)
                                Spacer(Modifier.width(4.dp))
                            }
                        }
                    }
                }
            }
        }
    }
}

/** One quick-action tile on a Bot profile (Chat, Voice, Pause/Resume). */
data class AidenBotActionTileItem(
    val action: AidenBotGlanceAction,
    val title: String,
    val enabled: Boolean = true,
    val onClick: () -> Unit
)

/**
 * Row of equal-width raised squircle tiles below the Bot profile header, matching iOS
 * `AidenBotActionTiles`. Stacks vertically at large accessibility text scales.
 */
@Composable
fun AidenBotActionTiles(
    tiles: List<AidenBotActionTileItem>,
    modifier: Modifier = Modifier
) {
    if (tiles.isEmpty()) return
    val effectiveScale = LocalDensity.current.fontScale * AidenTheme.config.fontSize.scaleFactor
    val stacked = effectiveScale >= 1.3f
    if (stacked) {
        Column(
            verticalArrangement = Arrangement.spacedBy(8.dp),
            modifier = modifier.fillMaxWidth()
        ) {
            tiles.forEach { tile ->
                AidenBotActionTileButton(tile = tile, stacked = true, modifier = Modifier.fillMaxWidth())
            }
        }
    } else {
        Row(
            horizontalArrangement = Arrangement.spacedBy(10.dp),
            modifier = modifier.fillMaxWidth()
        ) {
            tiles.forEach { tile ->
                AidenBotActionTileButton(tile = tile, stacked = false, modifier = Modifier.weight(1f))
            }
        }
    }
}

@Composable
private fun AidenBotActionTileButton(
    tile: AidenBotActionTileItem,
    stacked: Boolean,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val icon = when (tile.action) {
        AidenBotGlanceAction.CHAT -> Icons.Outlined.ChatBubbleOutline
        AidenBotGlanceAction.VOICE -> Icons.Outlined.GraphicEq
        AidenBotGlanceAction.PAUSE -> Icons.Outlined.PauseCircle
        AidenBotGlanceAction.RESUME -> Icons.Outlined.PlayCircle
    }
    Surface(
        onClick = tile.onClick,
        enabled = tile.enabled,
        color = palette.raised,
        shape = RoundedCornerShape(18.dp),
        modifier = modifier
            .heightIn(min = if (stacked) 56.dp else 72.dp)
            .alpha(if (tile.enabled) 1f else 0.45f)
    ) {
        if (stacked) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
                modifier = Modifier.padding(horizontal = 16.dp, vertical = 12.dp)
            ) {
                Icon(icon, contentDescription = null, tint = palette.foreground, modifier = Modifier.size(22.dp))
                Text(
                    text = tile.title,
                    style = MaterialTheme.typography.bodyMedium,
                    fontWeight = FontWeight.Medium,
                    color = palette.foreground,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
            }
        } else {
            Column(
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.Center,
                modifier = Modifier.padding(horizontal = 8.dp, vertical = 12.dp)
            ) {
                Icon(icon, contentDescription = null, tint = palette.foreground, modifier = Modifier.size(22.dp))
                Spacer(Modifier.size(6.dp))
                Text(
                    text = tile.title,
                    style = MaterialTheme.typography.labelLarge,
                    fontWeight = FontWeight.Medium,
                    color = palette.foreground,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
            }
        }
    }
}

internal fun aidenBotCapabilityIcon(symbol: String): ImageVector = when {
    symbol.contains("calendar") -> Icons.Default.CalendarMonth
    symbol.contains("envelope") || symbol.contains("mail") -> Icons.Default.Email
    symbol.contains("globe") || symbol.contains("web") -> Icons.Default.Language
    symbol.contains("person") || symbol.contains("contact") -> Icons.Default.Person
    symbol.contains("folder") -> Icons.Default.Folder
    symbol.contains("terminal") -> Icons.Default.Terminal
    symbol.contains("checklist") || symbol.contains("reminder") -> Icons.Default.Checklist
    symbol.contains("message") || symbol.contains("number") -> Icons.Default.Forum
    symbol.contains("note") || symbol.contains("externaldrive") -> Icons.Default.Description
    symbol.contains("photo") || symbol.contains("map") || symbol.contains("music") -> Icons.Default.Apps
    symbol.contains("forwardslash") -> Icons.Default.Code
    symbol.contains("briefcase") -> Icons.Default.TaskAlt
    else -> Icons.Default.Extension
}
