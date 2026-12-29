package sbtbiswas.AidenOnTheGo.features.bots

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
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
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay
import sbtbiswas.AidenOnTheGo.features.remote.AidenRemoteCoordinator
import sbtbiswas.AidenOnTheGo.models.AidenBotAccessMode
import sbtbiswas.AidenOnTheGo.models.AidenBotAccessView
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

/** One of the profile's one-tap tiles. */
enum class AidenBotGlanceAction(val symbol: String, val title: String) {
    CHAT("bubble.left", "Chat"),
    VOICE("waveform", "Voice"),
    PAUSE("hand.raised", "Pause"),
    RESUME("play.circle", "Resume")
}

enum class AidenBotCapabilityAccess(val title: String) {
    ALLOWED("Allowed"),
    ASKS_FIRST("Asks first"),
    OFF("Off")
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
fun aidenBotRelativeAgo(from: Instant, now: Instant): String {
    val seconds = maxOf(0L, java.time.Duration.between(from, now).seconds)
    if (seconds < 60L) return "just now"
    val minutes = seconds / 60L
    if (minutes < 60L) return "${minutes}m ago"
    val hours = minutes / 60L
    if (hours < 24L) return "${hours}h ago"
    return "${hours / 24L}d ago"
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
        locale: Locale = Locale.getDefault()
    ): String? {
        val parts = mutableListOf<String>()
        val status = statusWord(sessionState, paused)
        if (status != null) parts += status
        val machine = machineName?.trim().orEmpty()
        if (machine.isNotEmpty()) parts += "Runs on $machine"
        // A Bot at work is active now; a time would only repeat that.
        if (lastActive != null && status != WORKING_WORD) {
            val ago = aidenBotRelativeAgo(minOf(lastActive, now), now)
            parts += "active $ago"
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

    private fun statusWord(sessionState: AidenBotSessionState?, paused: Boolean): String? {
        if (paused || sessionState == AidenBotSessionState.PAUSED) return "Paused"
        return when (sessionState) {
            AidenBotSessionState.RUNNING -> WORKING_WORD
            AidenBotSessionState.NEEDS_MODEL -> "Needs a model"
            AidenBotSessionState.UNAVAILABLE -> "Unavailable"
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
    fun canUseItems(access: AidenBotAccessView, catalog: AidenBotCapabilityCatalog): List<AidenBotCapabilityItem> {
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
            items += AidenBotCapabilityItem("shell", "terminal", "Shell", access = null)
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
    fun subtitle(machine: String?, remembers: Boolean): String? {
        val parts = mutableListOf<String>()
        val name = machine?.trim().orEmpty()
        if (name.isNotEmpty()) parts += "Runs on $name"
        if (remembers) parts += "Remembers what you tell it"
        return if (parts.isEmpty()) null else parts.joinToString(" · ")
    }

    /** "Today 9:41 AM", "Yesterday 9:41 AM", "Nov 20, 9:41 AM", or with the year when another year. */
    fun timestamp(
        date: Instant,
        now: Instant,
        zone: ZoneId = ZoneId.systemDefault(),
        locale: Locale = Locale.getDefault()
    ): String {
        val clockFormatter = DateTimeFormatter.ofPattern("h:mm a", locale).withZone(zone)
        val clock = clockFormatter.format(date)
        val day = date.atZone(zone).toLocalDate()
        val today = now.atZone(zone).toLocalDate()
        if (day == today) return "Today $clock"
        if (day == today.minusDays(1)) return "Yesterday $clock"
        val dayFormatter = DateTimeFormatter.ofPattern(if (day.year == today.year) "MMM d" else "MMM d, yyyy", locale)
        return "${dayFormatter.format(day)}, $clock"
    }

    /** When the conversation began: its first message's time. */
    fun startedAt(entries: List<AidenBotSessionEntry>): Instant? {
        for (entry in entries) {
            if (entry is AidenBotSessionEntry.Message && entry.createdAt != null) return entry.createdAt
        }
        return null
    }

    /** The composer's resting line: "Message Meal Planner". */
    fun composerPlaceholder(name: String?): String {
        val trimmed = name?.trim().orEmpty()
        return if (trimmed.isEmpty()) "Message" else "Message $trimmed"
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
                text = AidenBotIntroCopy.timestamp(startedAt, now),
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
    state: AidenBotAvatarState? = null
) {
    val palette = AidenTheme.palette
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(10.dp),
        modifier = modifier.fillMaxWidth().padding(horizontal = 20.dp, vertical = 18.dp)
    ) {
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
        Text(
            text = name,
            style = MaterialTheme.typography.headlineSmall,
            fontWeight = FontWeight.Bold,
            color = palette.foreground,
            textAlign = TextAlign.Center,
            maxLines = 2,
            overflow = TextOverflow.Ellipsis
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
    Column(modifier = modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(
            text = "Memory",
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
                        modifier = Modifier.fillMaxWidth().padding(16.dp)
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
                val manageTitle = when (status) {
                    AidenBotMemoryStatus.EMPTY -> "Nothing remembered yet"
                    else -> "Manage memory"
                }
                val accessory = when (status) {
                    AidenBotMemoryStatus.UNREADABLE -> "Couldn’t be read"
                    is AidenBotMemoryStatus.REMEMBERS -> if (status.more > 0) "${status.more} more" else null
                    else -> null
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
    onManage: (() -> Unit)? = null
) {
    val palette = AidenTheme.palette
    val shown = items.take(maxOf(limit, 0))
    val hidden = items.size - shown.size
    Column(modifier = modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(
            text = "Can use",
            style = MaterialTheme.typography.titleSmall,
            fontWeight = FontWeight.SemiBold,
            color = palette.secondary,
            modifier = Modifier.padding(horizontal = 4.dp)
        )
        Surface(color = palette.raised, shape = MaterialTheme.shapes.large, modifier = Modifier.fillMaxWidth()) {
            Column {
                if (items.isEmpty()) {
                    Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.padding(16.dp)) {
                        Icon(Icons.Default.Extension, contentDescription = null, tint = palette.secondary, modifier = Modifier.size(18.dp))
                        Spacer(Modifier.width(12.dp))
                        Column {
                            Text("Nothing yet", style = MaterialTheme.typography.bodyMedium, color = palette.foreground)
                            Text("This Bot only chats.", style = MaterialTheme.typography.bodySmall, color = palette.secondary)
                        }
                    }
                }
                shown.forEach { item ->
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        modifier = Modifier.fillMaxWidth().heightIn(min = 48.dp).padding(horizontal = 16.dp)
                    ) {
                        Icon(aidenBotCapabilityIcon(item.symbol), contentDescription = null, tint = palette.secondary, modifier = Modifier.size(18.dp))
                        Spacer(Modifier.width(12.dp))
                        Text(item.title, style = MaterialTheme.typography.bodyMedium, color = palette.foreground, modifier = Modifier.weight(1f))
                        item.access?.let { access ->
                            Text(access.title, style = MaterialTheme.typography.bodySmall, color = palette.secondary)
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
                            Text("Manage", style = MaterialTheme.typography.bodyMedium, color = palette.foreground, modifier = Modifier.weight(1f))
                            if (hidden > 0) {
                                Text("$hidden more", style = MaterialTheme.typography.bodySmall, color = palette.secondary)
                                Spacer(Modifier.width(4.dp))
                            }
                        }
                    }
                }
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
