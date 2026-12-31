package sbtbiswas.AidenOnTheGo.features.shell

import androidx.annotation.StringRes
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material.icons.filled.Menu
import androidx.compose.material.icons.filled.Pause
import androidx.compose.material.icons.filled.Person
import androidx.compose.material.icons.filled.SdStorage
import androidx.compose.material.icons.filled.Tune
import androidx.compose.material.icons.filled.Warning
import androidx.compose.material.icons.outlined.Add
import androidx.compose.material.icons.outlined.AutoAwesome
import androidx.compose.material.icons.outlined.ErrorOutline
import androidx.compose.material.icons.outlined.Forum
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.material3.ripple
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.delay
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.config.AppConfig
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotCanonicalAvatarView
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotHomeRow
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotSemanticAvatarView
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotStatusTone
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotTemplatesSheet
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotTileStatus
import sbtbiswas.AidenOnTheGo.features.bots.AidenMeetYourFirstBot
import sbtbiswas.AidenOnTheGo.features.bots.aidenBotAvatarPresentation
import sbtbiswas.AidenOnTheGo.features.bots.aidenBotHomeAvatarTarget
import sbtbiswas.AidenOnTheGo.features.bots.aidenBotTileSecondaryColor
import sbtbiswas.AidenOnTheGo.features.bots.aidenBotWashColor
import sbtbiswas.AidenOnTheGo.features.bots.aidenReadableInk
import sbtbiswas.AidenOnTheGo.features.bots.rememberAidenBotAvatarState
import sbtbiswas.AidenOnTheGo.features.bots.tileStatus
import sbtbiswas.AidenOnTheGo.features.remote.AidenRemoteCoordinator
import sbtbiswas.AidenOnTheGo.models.AidenBotConversationItem
import sbtbiswas.AidenOnTheGo.models.AidenBotPreset
import sbtbiswas.AidenOnTheGo.models.AidenBotSummary
import sbtbiswas.AidenOnTheGo.models.AidenInstallation
import sbtbiswas.AidenOnTheGo.models.aidenCanonicalBotConversations
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteClient
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability
import sbtbiswas.AidenOnTheGo.ui.theme.AidenEmptyState
import sbtbiswas.AidenOnTheGo.ui.theme.AidenPrimaryButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSkeletonBlock
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.LocalAidenHaptics
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReadableWidth
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import sbtbiswas.AidenOnTheGo.ui.theme.tactilePress
import java.time.Instant
import java.util.Locale
import kotlin.math.PI
import kotlin.math.cos
import kotlin.math.sin

/** Why a computer can't offer Bots to this phone. */
enum class AidenBotsAvailabilityReason(@param:StringRes val titleRes: Int) {
    MOBILE_DISABLED(R.string.bots_availability_mobile_disabled),
    UNSUPPORTED(R.string.bots_availability_unsupported),
    NOT_GRANTED(R.string.bots_availability_not_granted)
}

/** What one paired computer says about Bots, resolved from its negotiated grants. */
sealed interface AidenBotsAvailability {
    val canOpen: Boolean
    val canWrite: Boolean
    val reason: AidenBotsAvailabilityReason?

    data class Available(override val canWrite: Boolean) : AidenBotsAvailability {
        override val canOpen: Boolean get() = true
        override val reason: AidenBotsAvailabilityReason? get() = null
    }

    data object MobileDisabled : AidenBotsAvailability {
        override val canOpen: Boolean get() = false
        override val canWrite: Boolean get() = false
        override val reason: AidenBotsAvailabilityReason get() = AidenBotsAvailabilityReason.MOBILE_DISABLED
    }

    data object Unsupported : AidenBotsAvailability {
        override val canOpen: Boolean get() = false
        override val canWrite: Boolean get() = false
        override val reason: AidenBotsAvailabilityReason get() = AidenBotsAvailabilityReason.UNSUPPORTED
    }

    data object NotGranted : AidenBotsAvailability {
        override val canOpen: Boolean get() = false
        override val canWrite: Boolean get() = false
        override val reason: AidenBotsAvailabilityReason get() = AidenBotsAvailabilityReason.NOT_GRANTED
    }

    companion object {
        fun resolve(
            installation: AidenInstallation?,
            mobileEnabled: Boolean = AppConfig.BOT_FIRST_MOBILE_ENABLED
        ): AidenBotsAvailability {
            if (!mobileEnabled) return MobileDisabled
            val supported = installation?.serverCapabilities
            if (installation == null || supported == null || !supported.contains(AidenRemoteCapability.BOT_READ)) {
                return Unsupported
            }
            if (!installation.deviceCapabilities.contains(AidenRemoteCapability.BOT_READ)) return NotGranted
            return Available(installation.canWriteBots)
        }
    }
}

/** String resource for the plain explanation of why a computer can't offer Bots. */
@StringRes
fun AidenBotsAvailability.tabExplanationRes(): Int? = reason?.titleRes

/** Plain explanation for a computer that can't offer Bots, matching the iOS copy. */
@Composable
fun AidenBotsAvailability.tabExplanation(): String? =
    reason?.let { stringResource(it.titleRes) }

/** One paired computer's Bots and the availability it negotiated. */
data class AidenUnifiedBotMachine(
    val label: AidenMachineLabel,
    val deviceId: String = "",
    val status: AidenMachineStatus = AidenMachineStatus.ONLINE,
    val availability: AidenBotsAvailability = AidenBotsAvailability.Available(canWrite = true),
    val bots: List<AidenBotSummary> = emptyList(),
    val conversations: List<AidenBotConversationItem> = emptyList()
)

/** One Bot row on the unified Bots tab, with its home machine resolved. */
data class AidenUnifiedBotRow(
    val id: AidenHostObjectId,
    val bot: AidenBotSummary,
    val conversation: AidenBotConversationItem? = null,
    val machineName: String
) {
    fun homeRow(): AidenBotHomeRow = AidenBotHomeRow(bot, conversation)

    fun status(now: Instant = Instant.now()): AidenBotTileStatus = homeRow().tileStatus(now)

    val lastActivityAt: Instant
        get() = bot.lastActiveAt ?: conversation?.updatedAt ?: bot.updatedAt

    /** Sort timestamp matching iOS and Bots Home: latest conversation activity, else Bot update. */
    val sortTimestamp: Instant
        get() = conversation?.updatedAt ?: bot.updatedAt
}

/** Sorts unified Bot rows by most recent conversation activity (`conversation?.updatedAt ?: bot.updatedAt`). */
fun aidenSortUnifiedBotRows(rows: List<AidenUnifiedBotRow>): List<AidenUnifiedBotRow> =
    rows.sortedWith(
        compareByDescending<AidenUnifiedBotRow> { it.sortTimestamp }
            .thenBy { it.bot.name.lowercase(Locale.ROOT) }
            .thenBy { it.bot.id }
    )

data class AidenUnifiedBotsSection(
    val instanceId: String,
    val label: AidenMachineLabel,
    val status: AidenMachineStatus,
    val availability: AidenBotsAvailability,
    val rows: List<AidenUnifiedBotRow>
)

data class AidenUnifiedBotsProjection(
    val sections: List<AidenUnifiedBotsSection>,
    val machines: List<AidenMachineLabel>,
    val offlineIds: Set<String>,
    val showsMachineChrome: Boolean,
    val canOpenNewBot: Boolean,
    val allUnavailableReason: AidenBotsAvailabilityReason?,
    val totalBotCount: Int,
    val isEmpty: Boolean
) {
    companion object {
        fun make(
            machines: List<AidenUnifiedBotMachine>,
            filter: AidenUnifiedMachineFilter = AidenUnifiedMachineFilter.All,
            query: String = "",
            sortByConversationActivity: Boolean = false
        ): AidenUnifiedBotsProjection {
            val uniqueMachines = machines.distinctBy { it.label.instanceId }
            val normalizedQuery = query.trim()
            val searching = normalizedQuery.isNotEmpty()
            val labels = uniqueMachines.filter { it.status != AidenMachineStatus.REVOKED }.map { it.label }
            val offlineIds = uniqueMachines
                .filter { it.status != AidenMachineStatus.ONLINE }
                .mapTo(mutableSetOf()) { it.label.instanceId }
            val canOpenNewBot = uniqueMachines.any { it.availability.canWrite }
            val allUnavailableReason = if (uniqueMachines.isNotEmpty() && uniqueMachines.none { it.availability.canOpen }) {
                uniqueMachines.firstNotNullOfOrNull { it.availability.reason }
            } else {
                null
            }

            val sections = mutableListOf<AidenUnifiedBotsSection>()
            for (machine in uniqueMachines) {
                if (!filter.matches(machine.label.instanceId)) continue
                val conversations = aidenCanonicalBotConversations(machine.conversations).associateBy { it.botId }
                val rows = if (machine.availability.canOpen) {
                    val mapped = machine.bots
                        .asSequence()
                        .filter { bot ->
                            !searching ||
                                bot.name.contains(normalizedQuery, ignoreCase = true) ||
                                bot.purpose.contains(normalizedQuery, ignoreCase = true)
                        }
                        .map { bot ->
                            AidenUnifiedBotRow(
                                id = AidenHostObjectId(machine.label.instanceId, machine.deviceId, bot.id),
                                bot = bot,
                                conversation = conversations[bot.id],
                                machineName = machine.label.name
                            )
                        }
                        .toList()
                    if (sortByConversationActivity) {
                        aidenSortUnifiedBotRows(mapped)
                    } else {
                        mapped.sortedWith(
                            compareByDescending<AidenUnifiedBotRow> { it.bot.updatedAt }
                                .thenBy { it.bot.name.lowercase(Locale.ROOT) }
                                .thenBy { it.bot.id }
                        )
                    }
                } else {
                    emptyList()
                }
                val keep = when {
                    filter is AidenUnifiedMachineFilter.Machine -> true
                    rows.isNotEmpty() -> true
                    searching -> false
                    !machine.availability.canOpen -> true
                    machine.status != AidenMachineStatus.ONLINE -> true
                    else -> false
                }
                if (!keep) continue
                sections += AidenUnifiedBotsSection(
                    instanceId = machine.label.instanceId,
                    label = machine.label,
                    status = machine.status,
                    availability = machine.availability,
                    rows = rows
                )
            }
            return AidenUnifiedBotsProjection(
                sections = sections,
                machines = labels,
                offlineIds = offlineIds,
                showsMachineChrome = labels.size >= 2,
                canOpenNewBot = canOpenNewBot,
                allUnavailableReason = allUnavailableReason,
                totalBotCount = sections.sumOf { it.rows.size },
                isEmpty = sections.all { it.rows.isEmpty() }
            )
        }
    }
}



/**
 * Builds the subtle subtitle below the Bots title, matching iOS `AidenBotGalleryCopy.subtitle`:
 * `"3 Bots on Studio Mac"`, `"5 Bots on 2 computers"`, or `null` when there are no Bots to count.
 */
fun aidenBotsSubtitle(
    botCount: Int,
    machineNames: List<String>,
    oneBotLabel: String,
    manyBotsLabel: String,
    computersCountLabel: (Int) -> String,
    onFormat: String = "%1\$s on %2\$s"
): String? {
    if (botCount <= 0) return null
    val botsText = if (botCount == 1) oneBotLabel else manyBotsLabel
    val distinctNames = machineNames
        .map { it.trim() }
        .filter { it.isNotEmpty() }
        .distinct()
    return when (distinctNames.size) {
        0 -> botsText
        1 -> String.format(Locale.getDefault(), onFormat, botsText, distinctNames.first())
        else -> String.format(Locale.getDefault(), onFormat, botsText, computersCountLabel(distinctNames.size))
    }
}

@Composable
private fun AidenBotsRoundIconButton(
    icon: ImageVector,
    contentDescription: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true
) {
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    val ink = if (enabled) palette.foreground else palette.secondary.copy(alpha = 0.4f)
    val border = if (focused) {
        BorderStroke(2.dp, palette.focusRing)
    } else {
        BorderStroke(0.75.dp, palette.foreground.copy(alpha = 0.08f))
    }
    Surface(
        onClick = {
            haptics.selection()
            onClick()
        },
        enabled = enabled,
        shape = CircleShape,
        color = palette.raised,
        contentColor = ink,
        border = border,
        interactionSource = interaction,
        modifier = modifier
            .size(48.dp)
            .tactilePress(interaction, targetScale = 0.92f)
            .semantics {
                role = Role.Button
                this.contentDescription = contentDescription
            }
    ) {
        Box(contentAlignment = Alignment.Center) {
            Icon(
                imageVector = icon,
                contentDescription = null,
                tint = ink,
                modifier = Modifier.size(22.dp)
            )
        }
    }
}

/** One Bot tile on the unified Bots gallery: 48dp avatar + status pill top, bold name + 2-line purpose bottom. */
@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun AidenUnifiedBotCard(
    row: AidenUnifiedBotRow,
    now: Instant,
    isOnline: Boolean,
    coordinator: AidenRemoteCoordinator?,
    activeInstanceId: String?,
    avatarClient: ((String) -> AidenRemoteClient?)?,
    onOpen: () -> Unit,
    onOpenProfile: () -> Unit,
    onOpenMemory: (() -> Unit)?,
    onOpenAdvanced: (() -> Unit)?,
    onDelete: (() -> Unit)?,
    modifier: Modifier = Modifier
) {
    val avatarClientForRow = if (isOnline) avatarClient?.invoke(row.id.instanceId) else null
    val avatarCoordinator = if (isOnline && coordinator != null && activeInstanceId == row.id.instanceId) {
        coordinator
    } else {
        null
    }
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    var menuOpen by remember { mutableStateOf(false) }
    val status = row.status(now)
    val homeRow = row.homeRow()
    val avatarColor = aidenBotAvatarPresentation(row.bot.avatar.semantic).color
    val wash = aidenBotWashColor(avatarColor, palette)
    val tileSecondaryInk = remember(wash, palette) { aidenBotTileSecondaryColor(wash, palette) }
    val avatarState = rememberAidenBotAvatarState(row.bot.id, aidenBotHomeAvatarTarget(homeRow))
    val avatarWorking = avatarState?.isActive ?: homeRow.isWorking
    val preview = homeRow.previewText(
        needsYourOk = stringResource(R.string.bots_preview_needs_your_ok),
        waitingOnComputer = stringResource(R.string.bots_preview_waiting_on_computer),
        sayHiFormat = stringResource(R.string.bots_preview_say_hi)
    )
    val purpose = row.bot.purpose.trim()
    val summary = if (row.conversation?.preview?.isNotBlank() == true) {
        preview
    } else if (purpose.isNotEmpty()) {
        purpose
    } else {
        preview
    }
    val moreLabel = stringResource(R.string.bots_more_options_cd, row.bot.name)
    val statusText = stringResource(aidenBotTileStatusLabelRes(status))
    val cardDescription = listOf(row.bot.name, statusText, summary).joinToString(", ")
    val profileLabel = stringResource(R.string.bot_menu_profile)
    val memoryLabel = stringResource(R.string.bot_menu_memory)
    val advancedLabel = stringResource(R.string.bot_menu_advanced)
    val deleteLabel = stringResource(R.string.action_delete)
    val menuItems = buildList<Triple<String, ImageVector, () -> Unit>> {
        add(Triple(profileLabel, Icons.Filled.Person, onOpenProfile))
        if (onOpenMemory != null) add(Triple(memoryLabel, Icons.Filled.SdStorage, onOpenMemory))
        if (onOpenAdvanced != null) add(Triple(advancedLabel, Icons.Filled.Tune, onOpenAdvanced))
    }
    val accessibilityActions = buildList {
        menuItems.forEach { (label, _, action) ->
            add(CustomAccessibilityAction(label) { action(); true })
        }
        if (onDelete != null) {
            add(CustomAccessibilityAction(deleteLabel) { onDelete(); true })
        }
    }
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    val tileShape = RoundedCornerShape(24.dp)

    Box(modifier = modifier) {
        Surface(
            shape = tileShape,
            color = wash,
            border = if (focused) BorderStroke(2.dp, palette.focusRing) else null,
            modifier = Modifier
                .fillMaxWidth()
                .fillMaxHeight()
                .heightIn(min = 160.dp)
                .tactilePress(interaction, targetScale = 0.98f)
                .clip(tileShape)
                .combinedClickable(
                    interactionSource = interaction,
                    indication = ripple(),
                    role = Role.Button,
                    onClick = {
                        haptics.selection()
                        onOpen()
                    },
                    onLongClickLabel = moreLabel,
                    onLongClick = {
                        haptics.selection()
                        menuOpen = true
                    }
                )
                .semantics {
                    contentDescription = cardDescription
                    customActions = accessibilityActions
                }
        ) {
            Column(
                modifier = Modifier
                    .clearAndSetSemantics { }
                    .padding(16.dp),
                verticalArrangement = Arrangement.spacedBy(4.dp)
            ) {
                Row(
                    verticalAlignment = Alignment.Top,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    modifier = Modifier.fillMaxWidth()
                ) {
                    if (coordinator != null || avatarClient != null) {
                        AidenBotCanonicalAvatarView(
                            avatar = row.bot.avatar,
                            botId = row.bot.id,
                            coordinator = avatarCoordinator,
                            client = avatarClientForRow,
                            botCache = coordinator?.botCache,
                            name = row.bot.name,
                            size = 48.dp,
                            working = avatarWorking,
                            state = avatarState
                        )
                    } else {
                        AidenBotSemanticAvatarView(
                            avatar = row.bot.avatar.semantic,
                            name = row.bot.name,
                            size = 48.dp,
                            working = avatarWorking,
                            state = avatarState
                        )
                    }
                    Spacer(Modifier.weight(1f))
                    AidenBotTileStatusChip(status = status, wash = wash)
                }
                Spacer(Modifier.height(14.dp))
                Spacer(Modifier.weight(1f))
                Text(
                    text = row.bot.name,
                    style = MaterialTheme.typography.titleMedium,
                    fontWeight = FontWeight.SemiBold,
                    color = palette.foreground,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis
                )
                Text(
                    text = summary,
                    style = MaterialTheme.typography.bodySmall,
                    color = tileSecondaryInk,
                    minLines = 2,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis
                )
            }
        }
        DropdownMenu(
            expanded = menuOpen,
            onDismissRequest = { menuOpen = false },
            containerColor = palette.raised
        ) {
            menuItems.forEach { (label, icon, action) ->
                DropdownMenuItem(
                    text = { Text(label) },
                    leadingIcon = { Icon(icon, contentDescription = null) },
                    onClick = {
                        menuOpen = false
                        action()
                    },
                    modifier = Modifier.heightIn(min = 48.dp)
                )
            }
            if (onDelete != null) {
                DropdownMenuItem(
                    text = { Text(deleteLabel, color = palette.dangerText) },
                    leadingIcon = { Icon(Icons.Filled.Delete, contentDescription = null, tint = palette.dangerText) },
                    onClick = {
                        menuOpen = false
                        onDelete()
                    },
                    modifier = Modifier.heightIn(min = 48.dp)
                )
            }
        }
    }
}

@StringRes
private fun aidenBotTileStatusLabelRes(status: AidenBotTileStatus): Int = when (status) {
    AidenBotTileStatus.WORKING -> R.string.bots_status_working
    AidenBotTileStatus.NEEDS_YOU -> R.string.bots_status_needs_you
    AidenBotTileStatus.PAUSED -> R.string.bots_status_paused
    AidenBotTileStatus.DONE -> R.string.bots_status_done
    AidenBotTileStatus.FAILED -> R.string.bots_status_failed
    AidenBotTileStatus.IDLE -> R.string.bots_status_idle
}

/**
 * Tile-aware status pill matching iOS `AidenBotTile`: shows the dotted-circle working glyph
 * alongside Done/Failed/Paused icons and keeps >= 4.5:1 ink contrast against the tile's tinted wash.
 */
@Composable
private fun AidenBotTileStatusChip(
    status: AidenBotTileStatus,
    wash: Color,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val toneColor: Color = when (status.tone) {
        AidenBotStatusTone.NEUTRAL -> palette.secondary
        AidenBotStatusTone.ACCENT -> palette.accent
        AidenBotStatusTone.WARNING -> palette.warning
        AidenBotStatusTone.SUCCESS -> palette.success
        AidenBotStatusTone.DANGER -> palette.danger
    }
    val fill = if (status.tone == AidenBotStatusTone.NEUTRAL) {
        palette.foreground.copy(alpha = 0.08f)
    } else {
        toneColor.copy(alpha = 0.14f)
    }
    val baseInk: Color = when (status.tone) {
        AidenBotStatusTone.NEUTRAL -> palette.secondary
        AidenBotStatusTone.ACCENT -> palette.accentText
        AidenBotStatusTone.WARNING -> palette.warningText
        AidenBotStatusTone.SUCCESS -> palette.successText
        AidenBotStatusTone.DANGER -> palette.dangerText
    }
    val ink = remember(baseInk, wash, palette.foreground) {
        aidenReadableInk(baseInk, toward = palette.foreground, on = listOf(wash), ratio = 4.5f)
    }
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(4.dp),
        modifier = modifier
            .background(fill, RoundedCornerShape(50))
            .padding(horizontal = 8.dp, vertical = 3.dp)
    ) {
        when (status) {
            AidenBotTileStatus.WORKING -> {
                Canvas(modifier = Modifier.size(12.dp)) {
                    val radius = size.minDimension * 0.36f
                    val dotRadius = size.minDimension * 0.095f
                    val cx = size.width / 2f
                    val cy = size.height / 2f
                    for (i in 0 until 8) {
                        val angle = i * (2.0 * PI / 8.0)
                        drawCircle(
                            color = ink,
                            radius = dotRadius,
                            center = Offset(
                                x = cx + (radius * cos(angle)).toFloat(),
                                y = cy + (radius * sin(angle)).toFloat()
                            )
                        )
                    }
                }
            }
            AidenBotTileStatus.DONE -> Icon(Icons.Default.Check, contentDescription = null, tint = ink, modifier = Modifier.size(12.dp))
            AidenBotTileStatus.FAILED -> Icon(Icons.Default.Warning, contentDescription = null, tint = ink, modifier = Modifier.size(12.dp))
            AidenBotTileStatus.PAUSED -> Icon(Icons.Default.Pause, contentDescription = null, tint = ink, modifier = Modifier.size(12.dp))
            AidenBotTileStatus.NEEDS_YOU, AidenBotTileStatus.IDLE -> Unit
        }
        Text(
            text = stringResource(status.labelRes),
            style = MaterialTheme.typography.labelSmall,
            fontWeight = FontWeight.SemiBold,
            color = ink,
            maxLines = 1
        )
    }
}

@Composable
private fun AidenBotsAddActionButton(
    enabled: Boolean,
    hasTemplates: Boolean,
    onNewBot: () -> Unit,
    onBrowseTemplates: () -> Unit
) {
    val palette = AidenTheme.palette
    var menuOpen by remember { mutableStateOf(false) }
    Box {
        AidenBotsRoundIconButton(
            icon = Icons.Outlined.Add,
            contentDescription = stringResource(R.string.bots_new),
            onClick = {
                if (hasTemplates) menuOpen = true else onNewBot()
            },
            enabled = enabled
        )
        if (hasTemplates) {
            DropdownMenu(
                expanded = menuOpen,
                onDismissRequest = { menuOpen = false },
                containerColor = palette.raised
            ) {
                DropdownMenuItem(
                    text = { Text(stringResource(R.string.bots_new)) },
                    leadingIcon = { Icon(Icons.Outlined.Add, contentDescription = null) },
                    onClick = {
                        menuOpen = false
                        onNewBot()
                    },
                    modifier = Modifier.heightIn(min = 48.dp)
                )
                DropdownMenuItem(
                    text = { Text(stringResource(R.string.bots_browse_templates)) },
                    leadingIcon = { Icon(Icons.Outlined.AutoAwesome, contentDescription = null) },
                    onClick = {
                        menuOpen = false
                        onBrowseTemplates()
                    },
                    modifier = Modifier.heightIn(min = 48.dp)
                )
            }
        }
    }
}

/** 2-column (or 1-column at large text scales) 160dp rounded tile skeleton grid matching the Bot gallery. */
@Composable
private fun AidenBotsTileSkeletonGrid(
    columnCount: Int,
    loadingDescription: String,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val tileShape = RoundedCornerShape(24.dp)
    val rows = if (columnCount > 1) 2 else 4
    Column(
        verticalArrangement = Arrangement.spacedBy(12.dp),
        modifier = modifier
            .fillMaxWidth()
            .padding(horizontal = 16.dp)
            .clearAndSetSemantics { contentDescription = loadingDescription }
    ) {
        repeat(rows) {
            Row(
                horizontalArrangement = Arrangement.spacedBy(12.dp),
                modifier = Modifier.fillMaxWidth()
            ) {
                repeat(columnCount) {
                    Surface(
                        color = palette.raised,
                        shape = tileShape,
                        modifier = Modifier
                            .weight(1f)
                            .height(160.dp)
                    ) {
                        Column(
                            verticalArrangement = Arrangement.spacedBy(6.dp),
                            modifier = Modifier.padding(16.dp)
                        ) {
                            Row(
                                verticalAlignment = Alignment.Top,
                                modifier = Modifier.fillMaxWidth()
                            ) {
                                AidenSkeletonBlock(width = 48.dp, height = 48.dp, shape = CircleShape)
                                Spacer(Modifier.weight(1f))
                                AidenSkeletonBlock(width = 56.dp, height = 22.dp, shape = RoundedCornerShape(50))
                            }
                            Spacer(Modifier.weight(1f))
                            AidenSkeletonBlock(modifier = Modifier.fillMaxWidth(0.72f), height = 16.dp)
                            AidenSkeletonBlock(modifier = Modifier.fillMaxWidth(0.9f), height = 12.dp)
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun AidenNewBotTile(
    onClick: () -> Unit,
    enabled: Boolean,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    val supporting = stringResource(R.string.bots_new_tile_supporting)
    val tileDescription = "${stringResource(R.string.bots_new)}, $supporting"
    Surface(
        onClick = {
            haptics.selection()
            onClick()
        },
        enabled = enabled,
        shape = RoundedCornerShape(24.dp),
        color = palette.sidebar,
        border = if (focused) BorderStroke(2.dp, palette.focusRing) else null,
        interactionSource = interaction,
        modifier = modifier
            .fillMaxWidth()
            .heightIn(min = 160.dp)
            .tactilePress(interaction, targetScale = 0.98f)
            .semantics { contentDescription = tileDescription }
    ) {
        Column(
            modifier = Modifier
                .clearAndSetSemantics { }
                .padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(4.dp)
        ) {
            Surface(
                shape = CircleShape,
                color = palette.raised,
                modifier = Modifier.size(48.dp)
            ) {
                Box(contentAlignment = Alignment.Center) {
                    Icon(
                        Icons.Outlined.Add,
                        contentDescription = null,
                        tint = palette.foreground,
                        modifier = Modifier.size(22.dp)
                    )
                }
            }
            Spacer(Modifier.height(14.dp))
            Spacer(Modifier.weight(1f))
            Text(
                text = stringResource(R.string.bots_new),
                style = MaterialTheme.typography.titleMedium,
                fontWeight = FontWeight.SemiBold,
                color = palette.foreground
            )
            Text(
                text = supporting,
                style = MaterialTheme.typography.bodySmall,
                color = aidenDrawerSecondaryInk(palette),
                minLines = 2,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis
            )
        }
    }
}

@Composable
private fun AidenAvailabilityNotice(reason: AidenBotsAvailabilityReason, modifier: Modifier = Modifier) {
    val palette = AidenTheme.palette
    Row(
        verticalAlignment = Alignment.Top,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        modifier = modifier.padding(horizontal = 20.dp, vertical = 4.dp)
    ) {
        Icon(
            Icons.Outlined.ErrorOutline,
            contentDescription = null,
            tint = palette.warningText,
            modifier = Modifier
                .padding(top = 1.dp)
                .size(16.dp)
        )
        Text(
            text = stringResource(reason.titleRes),
            style = MaterialTheme.typography.bodySmall,
            color = palette.secondary
        )
    }
}

private sealed interface AidenBotsGridCell {
    data class Bot(val row: AidenUnifiedBotRow) : AidenBotsGridCell
    data object NewBot : AidenBotsGridCell
}

/** The Bots tab root: every paired computer's Bots under one calm gallery. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AidenBotsTabScreen(
    machines: List<AidenUnifiedBotMachine>,
    onOpenBot: (AidenHostObjectId, AidenBotSummary) -> Unit,
    onOpenBotProfile: (AidenHostObjectId, AidenBotSummary) -> Unit,
    onNewBot: () -> Unit,
    onAddComputer: () -> Unit,
    modifier: Modifier = Modifier,
    onOpenBotMemory: ((AidenHostObjectId, AidenBotSummary) -> Unit)? = null,
    onOpenBotAdvanced: ((AidenHostObjectId, AidenBotSummary) -> Unit)? = null,
    onDeleteBot: ((AidenHostObjectId, AidenBotSummary) -> Unit)? = null,
    presets: List<AidenBotPreset> = emptyList(),
    startingPresetId: String? = null,
    onSelectTemplate: ((AidenBotPreset) -> Unit)? = null,
    onOpenTemplateBot: ((String) -> Unit)? = null,
    onRefresh: () -> Unit = {},
    isRefreshing: Boolean = false,
    isLoading: Boolean = false,
    filter: AidenUnifiedMachineFilter = AidenUnifiedMachineFilter.All,
    onFilterChange: ((AidenUnifiedMachineFilter) -> Unit)? = null,
    coordinator: AidenRemoteCoordinator? = null,
    avatarClient: ((String) -> AidenRemoteClient?)? = null,
    contentWindowInsets: WindowInsets = WindowInsets(0, 0, 0, 0),
    onOpenDrawer: (() -> Unit)? = null,
    showTopBar: Boolean = false,
    bottomContentPadding: Dp = 0.dp
) {
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    val effectiveFontScale = LocalDensity.current.fontScale * AidenTheme.config.fontSize.scaleFactor
    val columnCount = if (effectiveFontScale >= 1.3f) 1 else 2
    val activeInstanceId = if (coordinator != null) {
        coordinator.installationStore.activeInstallationId.collectAsStateWithLifecycle().value
    } else {
        null
    }
    var localFilter by remember { mutableStateOf(filter) }
    LaunchedEffect(filter) { localFilter = filter }
    val activeFilter = if (onFilterChange != null) filter else localFilter
    val selectFilter: (AidenUnifiedMachineFilter) -> Unit = { next ->
        if (onFilterChange != null) onFilterChange(next) else localFilter = next
    }
    val availableMachineIds = remember(machines) {
        machines.filter { it.status != AidenMachineStatus.REVOKED }.map { it.label.instanceId }
    }
    LaunchedEffect(activeFilter, availableMachineIds) {
        val settled = activeFilter.settled(availableMachineIds)
        if (settled != activeFilter) selectFilter(settled)
    }

    var now by remember { mutableStateOf(Instant.now()) }
    LaunchedEffect(Unit) {
        while (true) {
            delay(30_000)
            now = Instant.now()
        }
    }

    var showTemplatesSheet by remember { mutableStateOf(false) }
    val hasTemplates = presets.isNotEmpty() && onSelectTemplate != null

    val projection = remember(machines, activeFilter) {
        AidenUnifiedBotsProjection.make(
            machines = machines,
            filter = activeFilter,
            sortByConversationActivity = true
        )
    }
    val lastSectionWithRows = projection.sections.indexOfLast { it.rows.isNotEmpty() }
    val savedListName = stringResource(R.string.shell_area_bots)
    val canCreate = projection.canOpenNewBot && machines.isNotEmpty()
    val botMachineNames = remember(projection.sections) {
        projection.sections.filter { it.rows.isNotEmpty() }.map { it.label.name }
    }
    val distinctBotMachineCount = remember(botMachineNames) {
        botMachineNames.map { it.trim() }.filter { it.isNotEmpty() }.distinct().size
    }
    val oneBotLabel = stringResource(R.string.run_on_running_bots_part_one)
    val manyBotsLabel = stringResource(R.string.run_on_running_bots_part_many, projection.totalBotCount)
    val computersLabel = pluralStringResource(
        R.plurals.unified_inbox_machines_count,
        distinctBotMachineCount.coerceAtLeast(1),
        distinctBotMachineCount.coerceAtLeast(1)
    )
    val subtitle = aidenBotsSubtitle(
        botCount = projection.totalBotCount,
        machineNames = botMachineNames,
        oneBotLabel = oneBotLabel,
        manyBotsLabel = manyBotsLabel,
        computersCountLabel = { computersLabel },
        onFormat = stringResource(R.string.bots_subtitle_on)
    )

    Scaffold(
        modifier = modifier,
        containerColor = palette.canvas,
        contentWindowInsets = contentWindowInsets
    ) { padding ->
        Column(
            modifier = Modifier
                .fillMaxSize()
                .padding(padding)
        ) {
            if (showTopBar) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .statusBarsPadding()
                        .padding(horizontal = 16.dp, vertical = 6.dp)
                ) {
                    if (onOpenDrawer != null) {
                        AidenBotsRoundIconButton(
                            icon = Icons.Default.Menu,
                            contentDescription = stringResource(R.string.shell_v3_open_menu),
                            onClick = onOpenDrawer
                        )
                    }
                    Spacer(Modifier.weight(1f))
                    AidenBotsAddActionButton(
                        enabled = canCreate,
                        hasTemplates = hasTemplates,
                        onNewBot = onNewBot,
                        onBrowseTemplates = { showTemplatesSheet = true }
                    )
                }
            }
            PullToRefreshBox(
                isRefreshing = isRefreshing,
                onRefresh = onRefresh,
                modifier = Modifier
                    .fillMaxWidth()
                    .weight(1f)
            ) {
                LazyColumn(
                    modifier = Modifier
                        .fillMaxSize()
                        .aidenReadableWidth(),
                    contentPadding = PaddingValues(top = 4.dp, bottom = 32.dp + bottomContentPadding),
                    verticalArrangement = Arrangement.spacedBy(12.dp)
                ) {
                    item(key = "bots-title") {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(12.dp),
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(horizontal = 16.dp, vertical = 4.dp)
                        ) {
                            Column(
                                modifier = Modifier.weight(1f),
                                verticalArrangement = Arrangement.spacedBy(2.dp)
                            ) {
                                Text(
                                    text = stringResource(R.string.shell_area_bots),
                                    style = MaterialTheme.typography.headlineLarge,
                                    fontWeight = FontWeight.Bold,
                                    color = palette.foreground,
                                    modifier = Modifier.semantics { heading() }
                                )
                                if (subtitle != null) {
                                    Text(
                                        text = subtitle,
                                        style = MaterialTheme.typography.bodyMedium,
                                        color = palette.secondary,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis
                                    )
                                }
                            }
                            if (!showTopBar) {
                                AidenBotsAddActionButton(
                                    enabled = canCreate,
                                    hasTemplates = hasTemplates,
                                    onNewBot = onNewBot,
                                    onBrowseTemplates = { showTemplatesSheet = true }
                                )
                            }
                        }
                    }
                    if (projection.showsMachineChrome) {
                        item(key = "bots-machine-strip") {
                            AidenUnifiedMachineStrip(
                                labels = projection.machines,
                                offlineIds = projection.offlineIds,
                                filter = activeFilter,
                                onFilterChange = selectFilter
                            )
                        }
                    }
                    when {
                        isLoading && machines.isEmpty() -> item(key = "loading") {
                            AidenBotsTileSkeletonGrid(
                                columnCount = columnCount,
                                loadingDescription = stringResource(R.string.bots_loading_grid)
                            )
                        }
                        machines.isEmpty() -> item(key = "no-computers") {
                            AidenEmptyState(
                                icon = Icons.Outlined.Forum,
                                title = stringResource(R.string.bots_no_computers_title),
                                body = stringResource(R.string.bots_no_computers_body),
                                action = {
                                    AidenPrimaryButton(
                                        text = stringResource(R.string.machines_add_computer),
                                        onClick = onAddComputer,
                                        leadingIcon = Icons.Outlined.Add
                                    )
                                }
                            )
                        }
                        projection.allUnavailableReason != null && machines.size == 1 -> item(key = "unavailable") {
                            val reason = projection.allUnavailableReason
                            AidenEmptyState(
                                icon = Icons.Outlined.Forum,
                                title = stringResource(R.string.bots_unavailable_title),
                                body = stringResource(reason.titleRes)
                            )
                        }
                        projection.sections.isEmpty() -> item(key = "empty") {
                            AidenBotsEmptyState(
                                canOpenNewBot = projection.canOpenNewBot,
                                onNewBot = onNewBot,
                                presets = presets,
                                startingPresetId = startingPresetId,
                                onSelectTemplate = onSelectTemplate,
                                onOpenTemplateBot = onOpenTemplateBot
                            )
                        }
                        else -> {
                            projection.sections.forEachIndexed { sectionIndex, section ->
                                if (projection.showsMachineChrome) {
                                    item(key = "header-${section.instanceId}") {
                                        Text(
                                            text = section.label.name,
                                            style = MaterialTheme.typography.titleSmall,
                                            fontWeight = FontWeight.Medium,
                                            color = palette.secondary,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                            modifier = Modifier
                                                .fillMaxWidth()
                                                .padding(
                                                    start = 20.dp,
                                                    end = 20.dp,
                                                    top = if (sectionIndex == 0) 6.dp else 14.dp,
                                                    bottom = 0.dp
                                                )
                                                .semantics { heading() }
                                        )
                                    }
                                }
                                if (section.status != AidenMachineStatus.ONLINE) {
                                    item(key = "status-${section.instanceId}") {
                                        AidenUnifiedMachineSectionStatus(
                                            status = section.status,
                                            savedListName = savedListName
                                        )
                                    }
                                }
                                section.availability.reason?.let { reason ->
                                    item(key = "availability-${section.instanceId}") {
                                        AidenAvailabilityNotice(reason)
                                    }
                                }
                                val cells = buildList {
                                    section.rows.forEach { add(AidenBotsGridCell.Bot(it)) }
                                    if (projection.canOpenNewBot &&
                                        sectionIndex == lastSectionWithRows &&
                                        section.rows.isNotEmpty()
                                    ) {
                                        add(AidenBotsGridCell.NewBot)
                                    }
                                }
                                items(
                                    items = cells.chunked(columnCount).mapIndexed { index, chunk -> index to chunk },
                                    key = { (index, _) -> "grid-${section.instanceId}-$columnCount-$index" }
                                ) { (_, chunk) ->
                                    Row(
                                        modifier = Modifier
                                            .fillMaxWidth()
                                            .then(if (columnCount > 1) Modifier.height(IntrinsicSize.Min) else Modifier)
                                            .padding(horizontal = 16.dp)
                                            .then(if (!reduceMotion) Modifier.animateItem() else Modifier),
                                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                                        verticalAlignment = Alignment.Top
                                    ) {
                                        val tileModifier = if (columnCount > 1) {
                                            Modifier.weight(1f).fillMaxHeight()
                                        } else {
                                            Modifier.fillMaxWidth()
                                        }
                                        chunk.forEach { cell ->
                                            when (cell) {
                                                is AidenBotsGridCell.Bot -> {
                                                    val row = cell.row
                                                    AidenUnifiedBotCard(
                                                        row = row,
                                                        now = now,
                                                        isOnline = section.status == AidenMachineStatus.ONLINE,
                                                        coordinator = coordinator,
                                                        activeInstanceId = activeInstanceId,
                                                        avatarClient = avatarClient,
                                                        onOpen = { onOpenBot(row.id, row.bot) },
                                                        onOpenProfile = { onOpenBotProfile(row.id, row.bot) },
                                                        onOpenMemory = onOpenBotMemory?.let { callback -> { callback(row.id, row.bot) } },
                                                        onOpenAdvanced = onOpenBotAdvanced?.let { callback -> { callback(row.id, row.bot) } },
                                                        onDelete = onDeleteBot?.let { callback -> { callback(row.id, row.bot) } },
                                                        modifier = tileModifier
                                                    )
                                                }
                                                AidenBotsGridCell.NewBot -> {
                                                    AidenNewBotTile(
                                                        onClick = onNewBot,
                                                        enabled = projection.canOpenNewBot,
                                                        modifier = tileModifier
                                                    )
                                                }
                                            }
                                        }
                                        if (columnCount > 1 && chunk.size == 1) Spacer(Modifier.weight(1f))
                                    }
                                }
                            }
                            if (projection.isEmpty &&
                                projection.allUnavailableReason == null &&
                                projection.sections.none { it.availability.reason != null || it.status != AidenMachineStatus.ONLINE }
                            ) {
                                item(key = "empty-after-filter") {
                                    AidenBotsEmptyState(
                                        canOpenNewBot = projection.canOpenNewBot,
                                        onNewBot = onNewBot,
                                        presets = presets,
                                        startingPresetId = startingPresetId,
                                        onSelectTemplate = onSelectTemplate,
                                        onOpenTemplateBot = onOpenTemplateBot
                                    )
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if (showTemplatesSheet && hasTemplates) {
        AidenBotTemplatesSheet(
            presets = presets,
            isBusy = startingPresetId != null,
            canCreate = canCreate,
            onDismiss = { showTemplatesSheet = false },
            onUse = { preset ->
                showTemplatesSheet = false
                onSelectTemplate(preset)
            },
            onOpen = { existingBotId ->
                showTemplatesSheet = false
                if (onOpenTemplateBot != null) {
                    onOpenTemplateBot(existingBotId)
                } else {
                    presets.firstOrNull { it.existingBotId == existingBotId }?.let { onSelectTemplate(it) }
                }
            }
        )
    }
}

@Composable
private fun AidenBotsEmptyState(
    canOpenNewBot: Boolean,
    onNewBot: () -> Unit,
    presets: List<AidenBotPreset> = emptyList(),
    startingPresetId: String? = null,
    onSelectTemplate: ((AidenBotPreset) -> Unit)? = null,
    onOpenTemplateBot: ((String) -> Unit)? = null
) {
    if (presets.isNotEmpty() && onSelectTemplate != null && canOpenNewBot) {
        AidenMeetYourFirstBot(
            presets = presets,
            startingPresetId = startingPresetId,
            onStartChat = { preset ->
                val existing = preset.existingBotId
                if (existing != null && onOpenTemplateBot != null) {
                    onOpenTemplateBot(existing)
                } else {
                    onSelectTemplate(preset)
                }
            },
            onCreateMyOwn = onNewBot,
            modifier = Modifier.padding(top = 12.dp)
        )
    } else {
        AidenEmptyState(
            icon = Icons.Outlined.Forum,
            title = stringResource(R.string.bots_empty_title),
            body = stringResource(R.string.bots_empty_body),
            action = if (canOpenNewBot) {
                {
                    AidenPrimaryButton(
                        text = stringResource(R.string.bots_new),
                        onClick = onNewBot,
                        leadingIcon = Icons.Outlined.Add
                    )
                }
            } else {
                null
            }
        )
    }
}
