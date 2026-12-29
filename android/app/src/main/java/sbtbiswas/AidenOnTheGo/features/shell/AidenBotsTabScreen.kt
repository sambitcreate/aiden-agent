package sbtbiswas.AidenOnTheGo.features.shell

import androidx.annotation.StringRes
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material.icons.filled.MoreVert
import androidx.compose.material.icons.filled.Person
import androidx.compose.material.icons.filled.SdStorage
import androidx.compose.material.icons.filled.Tune
import androidx.compose.material.icons.outlined.Add
import androidx.compose.material.icons.outlined.ErrorOutline
import androidx.compose.material.icons.outlined.Forum
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.delay
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.config.AppConfig
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotCanonicalAvatarView
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotHomeRow
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotSemanticAvatarView
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotStatusChip
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotTileStatus
import sbtbiswas.AidenOnTheGo.features.bots.aidenBotAvatarPresentation
import sbtbiswas.AidenOnTheGo.features.bots.aidenBotRelativeAgo
import sbtbiswas.AidenOnTheGo.features.bots.aidenBotWashColor
import sbtbiswas.AidenOnTheGo.features.bots.tileStatus
import sbtbiswas.AidenOnTheGo.models.AidenBotConversationItem
import sbtbiswas.AidenOnTheGo.models.AidenBotSummary
import sbtbiswas.AidenOnTheGo.models.AidenInstallation
import sbtbiswas.AidenOnTheGo.features.remote.AidenRemoteCoordinator
import sbtbiswas.AidenOnTheGo.models.aidenCanonicalBotConversations
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteClient
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability
import sbtbiswas.AidenOnTheGo.ui.theme.AidenEmptyState
import sbtbiswas.AidenOnTheGo.ui.theme.AidenPrimaryButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSkeletonList
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReadableWidth
import java.time.Instant
import java.util.Locale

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
}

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
            query: String = ""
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
                    machine.bots
                        .asSequence()
                        .filter { bot ->
                            !searching ||
                                bot.name.contains(normalizedQuery, ignoreCase = true) ||
                                bot.purpose.contains(normalizedQuery, ignoreCase = true)
                        }
                        .sortedWith(
                            compareByDescending<AidenBotSummary> { it.updatedAt }
                                .thenBy { it.name.lowercase(Locale.ROOT) }
                                .thenBy { it.id }
                        )
                        .map { bot ->
                            AidenUnifiedBotRow(
                                id = AidenHostObjectId(machine.label.instanceId, machine.deviceId, bot.id),
                                bot = bot,
                                conversation = conversations[bot.id],
                                machineName = machine.label.name
                            )
                        }
                        .toList()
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



/** One Bot tile on the unified Bots gallery. */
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
    var menuOpen by remember { mutableStateOf(false) }
    val status = row.status(now)
    val homeRow = row.homeRow()
    val avatarColor = aidenBotAvatarPresentation(row.bot.avatar.semantic).color
    val wash = aidenBotWashColor(avatarColor, palette)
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
    val relativeTime = aidenBotRelativeAgo(
        from = row.lastActivityAt,
        now = now,
        justNow = stringResource(R.string.bots_age_just_now),
        minutesAgoFormat = stringResource(R.string.bots_age_minutes),
        hoursAgoFormat = stringResource(R.string.bots_age_hours),
        daysAgoFormat = stringResource(R.string.bots_age_days)
    )
    val moreLabel = stringResource(R.string.bots_more_options_cd, row.bot.name)
    val statusText = stringResource(aidenBotTileStatusLabelRes(status))
    val cardDescription = listOf(row.bot.name, statusText, summary).joinToString(", ")
    val menuItems = buildList<Triple<Int, androidx.compose.ui.graphics.vector.ImageVector, () -> Unit>> {
        add(Triple(R.string.bot_menu_profile, Icons.Filled.Person, onOpenProfile))
        if (onOpenMemory != null) add(Triple(R.string.bot_menu_memory, Icons.Filled.SdStorage, onOpenMemory))
        if (onOpenAdvanced != null) add(Triple(R.string.bot_menu_advanced, Icons.Filled.Tune, onOpenAdvanced))
    }

    Box(modifier = modifier) {
        Surface(
            onClick = onOpen,
            shape = MaterialTheme.shapes.large,
            color = wash,
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(min = 186.dp)
                .semantics { contentDescription = cardDescription }
        ) {
            Column(
                modifier = Modifier
                    .clearAndSetSemantics { }
                    .padding(14.dp),
                verticalArrangement = Arrangement.spacedBy(6.dp)
            ) {
                Row(
                    verticalAlignment = Alignment.Top,
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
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
                            working = homeRow.isWorking
                        )
                    } else {
                        AidenBotSemanticAvatarView(
                            avatar = row.bot.avatar.semantic,
                            name = row.bot.name,
                            size = 48.dp,
                            working = homeRow.isWorking
                        )
                    }
                    Spacer(Modifier.weight(1f))
                    AidenBotStatusChip(status = status)
                }
                Spacer(Modifier.height(6.dp))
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
                    color = palette.secondary,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis
                )
                Spacer(Modifier.weight(1f))
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier.fillMaxWidth()
                ) {
                    Text(
                        text = relativeTime,
                        style = MaterialTheme.typography.labelSmall,
                        color = palette.secondary,
                        maxLines = 1,
                        modifier = Modifier.weight(1f)
                    )
                    Spacer(Modifier.width(48.dp))
                }
            }
        }
        Box(modifier = Modifier.align(Alignment.BottomEnd)) {
            IconButton(
                onClick = { menuOpen = true },
                modifier = Modifier.size(48.dp)
            ) {
                Icon(
                    Icons.Filled.MoreVert,
                    contentDescription = moreLabel,
                    tint = palette.secondary,
                    modifier = Modifier.size(20.dp)
                )
            }
            DropdownMenu(
                expanded = menuOpen,
                onDismissRequest = { menuOpen = false },
                containerColor = palette.raised
            ) {
                menuItems.forEach { (labelRes, icon, action) ->
                    DropdownMenuItem(
                        text = { Text(stringResource(labelRes)) },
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
                        text = { Text(stringResource(R.string.action_delete), color = palette.dangerText) },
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

@Composable
private fun AidenNewBotTile(
    onClick: () -> Unit,
    enabled: Boolean,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val supporting = stringResource(R.string.bots_new_tile_supporting)
    val tileDescription = "${stringResource(R.string.bots_new)}, $supporting"
    Surface(
        onClick = onClick,
        enabled = enabled,
        shape = MaterialTheme.shapes.large,
        color = palette.sidebar,
        modifier = modifier
            .fillMaxWidth()
            .heightIn(min = 186.dp)
            .semantics { contentDescription = tileDescription }
    ) {
        Column(
            modifier = Modifier
                .clearAndSetSemantics { }
                .padding(14.dp),
            verticalArrangement = Arrangement.spacedBy(6.dp)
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
            Spacer(Modifier.height(6.dp))
            Text(
                text = stringResource(R.string.bots_new),
                style = MaterialTheme.typography.titleMedium,
                fontWeight = FontWeight.SemiBold,
                color = palette.foreground
            )
            Text(
                text = supporting,
                style = MaterialTheme.typography.bodySmall,
                color = palette.secondary,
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

/** The Bots tab root: every paired computer's Bots under one gallery. */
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
    onRefresh: () -> Unit = {},
    isRefreshing: Boolean = false,
    isLoading: Boolean = false,
    filter: AidenUnifiedMachineFilter = AidenUnifiedMachineFilter.All,
    onFilterChange: ((AidenUnifiedMachineFilter) -> Unit)? = null,
    coordinator: AidenRemoteCoordinator? = null,
    avatarClient: ((String) -> AidenRemoteClient?)? = null,
    contentWindowInsets: WindowInsets = WindowInsets(0, 0, 0, 0)
) {
    val palette = AidenTheme.palette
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

    val projection = remember(machines, activeFilter) {
        AidenUnifiedBotsProjection.make(machines = machines, filter = activeFilter)
    }
    val lastSectionWithRows = projection.sections.indexOfLast { it.rows.isNotEmpty() }
    val savedListName = stringResource(R.string.shell_area_bots)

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
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .aidenReadableWidth()
                    .padding(top = 8.dp, bottom = 6.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp)
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 16.dp)
                ) {
                    Text(
                        text = stringResource(R.string.shell_area_bots),
                        style = MaterialTheme.typography.headlineSmall,
                        fontWeight = FontWeight.SemiBold,
                        color = palette.foreground,
                        modifier = Modifier.weight(1f)
                    )
                    AidenShellIconAction(
                        icon = Icons.Outlined.Add,
                        contentDescription = stringResource(R.string.bots_new),
                        onClick = onNewBot,
                        enabled = projection.canOpenNewBot && machines.isNotEmpty()
                    )
                }
                if (projection.showsMachineChrome) {
                    AidenUnifiedMachineStrip(
                        labels = projection.machines,
                        offlineIds = projection.offlineIds,
                        filter = activeFilter,
                        onFilterChange = selectFilter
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
                    contentPadding = PaddingValues(bottom = 32.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp)
                ) {
                    when {
                        isLoading && machines.isEmpty() -> item(key = "loading") {
                            AidenSkeletonList(
                                count = 4,
                                loadingDescription = stringResource(R.string.state_loading)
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
                                onNewBot = onNewBot
                            )
                        }
                        else -> {
                            projection.sections.forEachIndexed { sectionIndex, section ->
                                if (projection.showsMachineChrome) {
                                    item(key = "header-${section.instanceId}") {
                                        AidenUnifiedMachineSectionHeader(
                                            label = section.label,
                                            status = section.status,
                                            modifier = Modifier.padding(top = if (sectionIndex == 0) 10.dp else 16.dp)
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
                                    items = cells.chunked(2).mapIndexed { index, chunk -> index to chunk },
                                    key = { (index, _) -> "grid-${section.instanceId}-$index" }
                                ) { (_, chunk) ->
                                    Row(
                                        modifier = Modifier
                                            .fillMaxWidth()
                                            .padding(horizontal = 16.dp),
                                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                                        verticalAlignment = Alignment.Top
                                    ) {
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
                                                        modifier = Modifier.weight(1f)
                                                    )
                                                }
                                                AidenBotsGridCell.NewBot -> {
                                                    AidenNewBotTile(
                                                        onClick = onNewBot,
                                                        enabled = projection.canOpenNewBot,
                                                        modifier = Modifier.weight(1f)
                                                    )
                                                }
                                            }
                                        }
                                        if (chunk.size == 1) Spacer(Modifier.weight(1f))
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
                                        onNewBot = onNewBot
                                    )
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun AidenBotsEmptyState(canOpenNewBot: Boolean, onNewBot: () -> Unit) {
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
