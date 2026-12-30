package sbtbiswas.AidenOnTheGo.features.shell

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.snap
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.outlined.Add
import androidx.compose.material.icons.outlined.Close
import androidx.compose.material.icons.outlined.Devices
import androidx.compose.material.icons.outlined.Dns
import androidx.compose.material3.BottomSheetDefaults
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.material3.ripple
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.config.AidenPalette
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineFinish
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineIcon
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineKind
import sbtbiswas.AidenOnTheGo.features.shared.AidenStillBottomSheet
import sbtbiswas.AidenOnTheGo.models.AidenHomeMachineSummary
import sbtbiswas.AidenOnTheGo.models.AidenServerHost
import sbtbiswas.AidenOnTheGo.ui.theme.AidenMotion
import sbtbiswas.AidenOnTheGo.ui.theme.AidenShape
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSkeletonList
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.LocalAidenHaptics
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import sbtbiswas.AidenOnTheGo.ui.theme.tactilePress
import java.time.Duration
import java.time.Instant
import java.util.Locale

/** What the phone can tell about a paired computer. It can't tell asleep from off, so the rest are offline. */
enum class AidenRunOnPower { ONLINE, CONNECTING, OFFLINE, NEEDS_PAIRING, REVOKED }

/** Semantic tone of a Run-On row, mapped to [AidenTheme.palette] in the sheet. */
enum class AidenRunOnTone { SUCCESS, WARNING, DANGER, NEUTRAL }

/** How many Bots and chats are running on one computer. Nil Bots means the Inbox can't count them. */
data class AidenRunOnActivity(
    val runningBots: Int? = null,
    val runningChats: Int = 0
)

/** Localized copy for [AidenRunOnResolver], defaulting to the iOS wording for pure tests. */
data class AidenRunOnCopy(
    val online: String = "Online",
    val connecting: String = "Connecting…",
    val offline: String = "Offline",
    val offlineLastSeenFormat: String = "Offline · last seen %1\$s",
    val needsPairing: String = "Needs pairing",
    val revoked: String = "Access revoked",
    val platformLinux: String = "Linux",
    val platformMac: String = "Mac",
    val botsRunningOne: String = "1 Bot running",
    val botsRunningManyFormat: String = "%1\$d Bots running",
    val chatsRunningOne: String = "1 chat running",
    val chatsRunningManyFormat: String = "%1\$d chats running",
    val botsPartOne: String = "1 Bot",
    val botsPartManyFormat: String = "%1\$d Bots",
    val chatsPartOne: String = "1 chat",
    val chatsPartManyFormat: String = "%1\$d chats",
    val bothRunningFormat: String = "%1\$s, %2\$s running",
    val justNow: String = "just now",
    val minutesAgoFormat: String = "%1\$dm ago",
    val hoursAgoFormat: String = "%1\$dh ago",
    val daysAgoFormat: String = "%1\$dd ago"
)

/** One computer as the Run-On sheet lists it: what it is, whether it can take work, and its line. */
data class AidenRunOnComputer(
    val id: String,
    val name: String,
    val power: AidenRunOnPower,
    val kind: AidenMachineKind,
    val finish: AidenMachineFinish,
    val isSelected: Boolean,
    /** "Online · 3 Bots running", "Offline", "Linux · Online". */
    val status: String,
    val tone: AidenRunOnTone,
    val keepAwakeActive: Boolean = false,
    val isServer: Boolean = false
) {
    /** Revoked or unpairable: it has to be paired again before it takes work. */
    val canBeChosen: Boolean get() = power != AidenRunOnPower.REVOKED && power != AidenRunOnPower.NEEDS_PAIRING

    val accessibilityLabel: String
        get() = if (isServer) "$name, Aiden Server, $status" else "$name, $status"
}

/**
 * Pure Run-On model, ported from iOS `AidenRunOnSheet.swift`: turns paired computers into
 * sheet rows, picks the default Run-On computer, and names how much runs on each.
 */
object AidenRunOnResolver {
    /** The computer new work starts on: the remembered one while still paired, else an online one. */
    fun defaultSelection(
        machines: List<AidenHomeMachineSummary>,
        preferredId: String? = null
    ): String? {
        val preferred = machines.firstOrNull { it.instanceId == preferredId && !it.isRevoked }
        if (preferred != null) return preferred.instanceId
        val online = machines.firstOrNull { it.isConnected }
        if (online != null) return online.instanceId
        return machines.firstOrNull { !it.isRevoked }?.instanceId
    }

    fun powerOf(machine: AidenHomeMachineSummary): AidenRunOnPower = when {
        machine.isRevoked -> AidenRunOnPower.REVOKED
        machine.isOnline -> AidenRunOnPower.ONLINE
        else -> AidenRunOnPower.OFFLINE
    }

    /** Maps every [AidenMachineStatus] (including CONNECTING and NEEDS_PAIRING) to [AidenRunOnPower]. */
    fun powerOf(status: AidenMachineStatus): AidenRunOnPower = when (status) {
        AidenMachineStatus.ONLINE -> AidenRunOnPower.ONLINE
        AidenMachineStatus.CONNECTING -> AidenRunOnPower.CONNECTING
        AidenMachineStatus.OFFLINE -> AidenRunOnPower.OFFLINE
        AidenMachineStatus.NEEDS_PAIRING -> AidenRunOnPower.NEEDS_PAIRING
        AidenMachineStatus.REVOKED -> AidenRunOnPower.REVOKED
    }

    /** Linux is named; a Mac running the Aiden app draws as itself and carries no label. */
    fun platformLabel(kind: AidenMachineKind, copy: AidenRunOnCopy = AidenRunOnCopy()): String? = when (kind) {
        AidenMachineKind.LINUX_MINI,
        AidenMachineKind.LINUX_WORKSTATION,
        AidenMachineKind.LINUX_DESKTOP -> copy.platformLinux
        else -> null
    }

    /**
     * Platform label from revision 71 host metadata, matching iOS `AidenRunOnResolver.platformLabel`:
     * Linux hosts are labeled `"Linux"` and macOS headless servers (`aiden serve`) are labeled `"Mac"`.
     */
    fun platformLabel(host: AidenServerHost?, copy: AidenRunOnCopy = AidenRunOnCopy()): String? {
        if (host == null) return null
        return when {
            host.platform == AidenServerHost.Platform.LINUX -> copy.platformLinux
            host.kind == AidenServerHost.Kind.SERVER && host.platform == AidenServerHost.Platform.DARWIN ->
                copy.platformMac
            else -> null
        }
    }

    fun toneOf(power: AidenRunOnPower): AidenRunOnTone = when (power) {
        AidenRunOnPower.ONLINE -> AidenRunOnTone.SUCCESS
        AidenRunOnPower.CONNECTING, AidenRunOnPower.NEEDS_PAIRING -> AidenRunOnTone.WARNING
        AidenRunOnPower.REVOKED -> AidenRunOnTone.DANGER
        AidenRunOnPower.OFFLINE -> AidenRunOnTone.NEUTRAL
    }

    /** "3 Bots running", "1 chat running", "2 Bots, 1 chat running", or nil for nothing running. */
    fun running(activity: AidenRunOnActivity, copy: AidenRunOnCopy = AidenRunOnCopy()): String? {
        val bots = activity.runningBots ?: 0
        val chats = activity.runningChats
        return when {
            bots == 0 && chats == 0 -> null
            chats == 0 -> if (bots == 1) copy.botsRunningOne else format(copy.botsRunningManyFormat, bots)
            bots == 0 -> if (chats == 1) copy.chatsRunningOne else format(copy.chatsRunningManyFormat, chats)
            else -> {
                val botPart = if (bots == 1) copy.botsPartOne else format(copy.botsPartManyFormat, bots)
                val chatPart = if (chats == 1) copy.chatsPartOne else format(copy.chatsPartManyFormat, chats)
                format(copy.bothRunningFormat, botPart, chatPart)
            }
        }
    }

    fun status(
        power: AidenRunOnPower,
        activity: AidenRunOnActivity = AidenRunOnActivity(),
        lastConnectedAt: Instant? = null,
        now: Instant = Instant.now(),
        copy: AidenRunOnCopy = AidenRunOnCopy()
    ): String = when (power) {
        AidenRunOnPower.ONLINE -> {
            val base = copy.online
            val running = running(activity, copy)
            if (running == null) base else "$base · $running"
        }
        AidenRunOnPower.CONNECTING -> copy.connecting
        AidenRunOnPower.OFFLINE -> if (lastConnectedAt != null) {
            format(copy.offlineLastSeenFormat, relativeAgo(lastConnectedAt, now, copy))
        } else {
            copy.offline
        }
        AidenRunOnPower.NEEDS_PAIRING -> copy.needsPairing
        AidenRunOnPower.REVOKED -> copy.revoked
    }

    fun computers(
        machines: List<AidenHomeMachineSummary>,
        selectedId: String? = null,
        activity: Map<String, AidenRunOnActivity> = emptyMap(),
        lastConnectedAt: Map<String, Instant> = emptyMap(),
        excluding: Set<String> = emptySet(),
        now: Instant = Instant.now(),
        copy: AidenRunOnCopy = AidenRunOnCopy(),
        statuses: Map<String, AidenMachineStatus> = emptyMap(),
        hosts: Map<String, AidenServerHost> = emptyMap(),
        serverInstanceIds: Set<String> = emptySet()
    ): List<AidenRunOnComputer> {
        val effectiveSelected = selectedId ?: defaultSelection(machines)
        return machines
            .filter { it.instanceId !in excluding }
            .map { machine ->
                val power = statuses[machine.instanceId]?.let(::powerOf) ?: powerOf(machine)
                val host = hosts[machine.instanceId]
                val isServer = host?.isHeadlessServer == true || machine.instanceId in serverInstanceIds
                val machineActivity = activity[machine.instanceId] ?: AidenRunOnActivity()
                val platform = platformLabel(host, copy) ?: platformLabel(machine.machineKind, copy)
                val parts = listOfNotNull(
                    platform,
                    status(power, machineActivity, lastConnectedAt[machine.instanceId], now, copy)
                )
                AidenRunOnComputer(
                    id = machine.instanceId,
                    name = machine.name,
                    power = power,
                    kind = machine.machineKind,
                    finish = machine.machineFinish,
                    isSelected = machine.instanceId == effectiveSelected,
                    status = parts.joinToString(" · "),
                    tone = toneOf(power),
                    keepAwakeActive = machine.keepAwakeActive,
                    isServer = isServer
                )
            }
    }

    /** Turns full [AidenMachineRow]s into Run-On rows, preserving CONNECTING, NEEDS_PAIRING and headless server glyphs. */
    fun computersFromRows(
        rows: List<AidenMachineRow>,
        activity: Map<String, AidenRunOnActivity> = emptyMap(),
        keepAwakeIds: Set<String> = emptySet(),
        excluding: Set<String> = emptySet(),
        now: Instant = Instant.now(),
        copy: AidenRunOnCopy = AidenRunOnCopy()
    ): List<AidenRunOnComputer> = rows
        .filter { it.id !in excluding }
        .map { row ->
            val power = powerOf(row.status)
            val isServer = row.host?.isHeadlessServer == true
            val platform = platformLabel(row.host, copy) ?: platformLabel(row.kind, copy)
            val parts = listOfNotNull(
                platform,
                status(power, activity[row.id] ?: AidenRunOnActivity(), row.lastConnectedAt, now, copy)
            )
            AidenRunOnComputer(
                id = row.id,
                name = row.name,
                power = power,
                kind = row.kind,
                finish = row.finish,
                isSelected = row.isSelected,
                status = parts.joinToString(" · "),
                tone = toneOf(power),
                keepAwakeActive = row.id in keepAwakeIds,
                isServer = isServer
            )
        }

    private fun relativeAgo(instant: Instant, now: Instant, copy: AidenRunOnCopy): String {
        val seconds = Duration.between(instant, now).seconds.coerceAtLeast(0)
        return when {
            seconds < 60 -> copy.justNow
            seconds < 3_600 -> format(copy.minutesAgoFormat, (seconds / 60).toInt())
            seconds < 86_400 -> format(copy.hoursAgoFormat, (seconds / 3_600).toInt())
            else -> format(copy.daysAgoFormat, (seconds / 86_400).toInt())
        }
    }

    private fun format(template: String, vararg args: Any): String =
        String.format(Locale.ROOT, template, *args)
}

@Composable
fun rememberAidenRunOnCopy(): AidenRunOnCopy = AidenRunOnCopy(
    online = stringResource(R.string.run_on_power_online),
    connecting = stringResource(R.string.run_on_power_connecting),
    offline = stringResource(R.string.run_on_power_offline),
    offlineLastSeenFormat = stringResource(R.string.run_on_power_offline_last_seen),
    needsPairing = stringResource(R.string.run_on_power_needs_pairing),
    revoked = stringResource(R.string.run_on_power_revoked),
    platformLinux = stringResource(R.string.run_on_platform_linux),
    platformMac = stringResource(R.string.run_on_platform_mac),
    botsRunningOne = stringResource(R.string.run_on_running_bots_one),
    botsRunningManyFormat = stringResource(R.string.run_on_running_bots_many),
    chatsRunningOne = stringResource(R.string.run_on_running_chats_one),
    chatsRunningManyFormat = stringResource(R.string.run_on_running_chats_many),
    botsPartOne = stringResource(R.string.run_on_running_bots_part_one),
    botsPartManyFormat = stringResource(R.string.run_on_running_bots_part_many),
    chatsPartOne = stringResource(R.string.run_on_running_chats_part_one),
    chatsPartManyFormat = stringResource(R.string.run_on_running_chats_part_many),
    bothRunningFormat = stringResource(R.string.run_on_running_both),
    justNow = stringResource(R.string.bots_age_just_now),
    minutesAgoFormat = stringResource(R.string.bots_age_minutes),
    hoursAgoFormat = stringResource(R.string.bots_age_hours),
    daysAgoFormat = stringResource(R.string.bots_age_days)
)

/**
 * The Run on sheet (concept 12): every paired computer with whether it's up, what's
 * running on it, whether it's holding itself awake, and a check on the computer new work
 * starts on. Choosing one makes it where new chats and Bots start; pairing another starts
 * here, and the Computers page is a row away.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AidenRunOnSheet(
    computers: List<AidenRunOnComputer>,
    onSelect: (AidenRunOnComputer) -> Unit,
    onAddComputer: () -> Unit,
    onManageComputers: () -> Unit,
    onDismiss: () -> Unit,
    modifier: Modifier = Modifier,
    failureMessage: String? = null,
    isLoading: Boolean = false
) {
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    val body: @Composable () -> Unit = {
        AidenRunOnSheetContent(
            computers = computers,
            onSelect = onSelect,
            onAddComputer = onAddComputer,
            onManageComputers = onManageComputers,
            onDismiss = onDismiss,
            failureMessage = failureMessage,
            isLoading = isLoading,
            modifier = modifier
        )
    }
    if (reduceMotion) {
        AidenStillBottomSheet(
            onDismiss = onDismiss,
            containerColor = palette.canvas,
            showsDragHandle = true
        ) { body() }
    } else {
        ModalBottomSheet(
            onDismissRequest = onDismiss,
            sheetState = sheetState,
            containerColor = palette.canvas,
            scrimColor = palette.scrim,
            dragHandle = {
                BottomSheetDefaults.DragHandle(
                    color = palette.foreground.copy(alpha = 0.22f)
                )
            }
        ) { body() }
    }
}

@Composable
private fun AidenRunOnSheetContent(
    computers: List<AidenRunOnComputer>,
    onSelect: (AidenRunOnComputer) -> Unit,
    onAddComputer: () -> Unit,
    onManageComputers: () -> Unit,
    onDismiss: () -> Unit,
    failureMessage: String?,
    isLoading: Boolean,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    Column(
        modifier = modifier
            .fillMaxWidth()
            .verticalScroll(rememberScrollState())
            .navigationBarsPadding()
            .padding(start = 20.dp, end = 20.dp, top = 12.dp, bottom = 24.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp)
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp)
        ) {
            Text(
                text = stringResource(R.string.run_on_title),
                style = MaterialTheme.typography.headlineSmall,
                fontWeight = FontWeight.SemiBold,
                color = palette.foreground,
                modifier = Modifier
                    .weight(1f)
                    .semantics { heading() }
            )
            AidenShellRoundIconButton(
                icon = Icons.Outlined.Close,
                contentDescription = stringResource(R.string.action_close),
                onClick = onDismiss,
                containerColor = palette.raised
            )
        }
        Text(
            text = stringResource(R.string.run_on_subtitle),
            style = MaterialTheme.typography.bodyMedium,
            color = palette.secondary
        )
        when {
            isLoading -> AidenRunOnSkeleton()
            computers.isEmpty() -> Text(
                text = stringResource(R.string.run_on_no_computers),
                style = MaterialTheme.typography.bodyMedium,
                color = palette.secondary,
                modifier = Modifier.padding(horizontal = 4.dp, vertical = 4.dp)
            )
            else -> Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .selectableGroup(),
                verticalArrangement = Arrangement.spacedBy(4.dp)
            ) {
                computers.forEach { computer -> AidenRunOnRow(computer = computer, onClick = onSelect) }
            }
        }
        if (failureMessage != null) {
            Text(
                text = failureMessage,
                style = MaterialTheme.typography.bodySmall,
                color = palette.secondary,
                modifier = Modifier.padding(horizontal = 4.dp)
            )
        }
        HorizontalDivider(
            thickness = 0.5.dp,
            color = palette.foreground.copy(alpha = 0.08f)
        )
        AidenRunOnActionRow(
            icon = Icons.Outlined.Add,
            title = stringResource(R.string.run_on_add),
            subtitle = stringResource(R.string.run_on_add_subtitle),
            onClick = {
                haptics.selection()
                onAddComputer()
            },
            modifier = Modifier.testTag("aiden.runOn.add")
        )
        if (computers.isNotEmpty()) {
            AidenRunOnActionRow(
                icon = Icons.Outlined.Devices,
                title = stringResource(R.string.run_on_manage),
                subtitle = null,
                onClick = {
                    haptics.selection()
                    onManageComputers()
                },
                modifier = Modifier.testTag("aiden.runOn.manage")
            )
        }
    }
}

@Composable
private fun AidenRunOnSkeleton() {
    val loadingDescription = stringResource(R.string.run_on_loading)
    Column(modifier = Modifier.fillMaxWidth()) {
        AidenSkeletonList(
            count = 2,
            loadingDescription = loadingDescription
        )
    }
}

@Composable
private fun AidenRunOnRow(
    computer: AidenRunOnComputer,
    onClick: (AidenRunOnComputer) -> Unit
) {
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    val reduceMotion = aidenReduceMotion()
    val interaction = remember { MutableInteractionSource() }
    val shape = AidenShape.Button
    val background by animateColorAsState(
        targetValue = if (computer.isSelected) palette.foreground.copy(alpha = 0.07f) else Color.Transparent,
        animationSpec = AidenMotion.nonSpatial(reduceMotion),
        label = "run_on_row_background"
    )
    val pairAgainHint = stringResource(R.string.run_on_pair_again_hint)
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .heightIn(min = 56.dp)
            .clip(shape)
            .background(background)
            .tactilePress(interaction, targetScale = 0.99f)
            .selectable(
                selected = computer.isSelected,
                enabled = computer.canBeChosen,
                role = Role.RadioButton,
                interactionSource = interaction,
                indication = ripple(),
                onClick = {
                    haptics.selection()
                    onClick(computer)
                }
            )
            .semantics {
                contentDescription = computer.accessibilityLabel
                if (!computer.canBeChosen) stateDescription = pairAgainHint
            }
            .padding(horizontal = 12.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp)
    ) {
        Box(
            contentAlignment = Alignment.Center,
            modifier = Modifier
                .size(32.dp)
                .clearAndSetSemantics {}
        ) {
            if (computer.isServer) {
                Icon(
                    imageVector = Icons.Outlined.Dns,
                    contentDescription = null,
                    tint = if (computer.canBeChosen) palette.foreground else palette.secondary,
                    modifier = Modifier.size(22.dp)
                )
            } else {
                AidenMachineIcon(
                    kind = computer.kind,
                    finish = computer.finish,
                    size = 32.dp,
                    isOnline = computer.power == AidenRunOnPower.ONLINE
                )
            }
        }
        Column(
            modifier = Modifier
                .weight(1f)
                .clearAndSetSemantics {},
            verticalArrangement = Arrangement.spacedBy(2.dp)
        ) {
            Text(
                text = computer.name,
                style = MaterialTheme.typography.bodyLarge,
                fontWeight = FontWeight.SemiBold,
                color = if (computer.canBeChosen) palette.foreground else palette.secondary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis
            )
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                modifier = Modifier.fillMaxWidth()
            ) {
                Box(
                    modifier = Modifier
                        .size(7.dp)
                        .clip(CircleShape)
                        .background(runOnToneColor(computer.tone, palette))
                )
                Text(
                    text = computer.status,
                    style = MaterialTheme.typography.bodySmall,
                    color = if (computer.isSelected) palette.foreground else palette.secondary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f, fill = false)
                )
                if (computer.keepAwakeActive) {
                    AidenRunOnKeepAwakeChip()
                }
            }
        }
        AnimatedVisibility(
            visible = computer.isSelected,
            enter = if (reduceMotion) {
                fadeIn(snap())
            } else {
                fadeIn(AidenMotion.short(false)) + scaleIn(AidenMotion.snappy(false), initialScale = 0.75f)
            },
            exit = if (reduceMotion) {
                fadeOut(snap())
            } else {
                fadeOut(AidenMotion.short(false)) + scaleOut(AidenMotion.snappy(false), targetScale = 0.75f)
            }
        ) {
            Icon(
                imageVector = Icons.Default.Check,
                contentDescription = null,
                tint = palette.accentText,
                modifier = Modifier.size(20.dp)
            )
        }
    }
}

@Composable
private fun AidenRunOnKeepAwakeChip(modifier: Modifier = Modifier) {
    val palette = AidenTheme.palette
    Surface(
        shape = CircleShape,
        color = palette.success.copy(alpha = 0.12f),
        modifier = modifier
    ) {
        Row(
            modifier = Modifier.padding(horizontal = 8.dp, vertical = 3.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(4.dp)
        ) {
            Box(
                modifier = Modifier
                    .size(5.dp)
                    .clip(CircleShape)
                    .background(palette.success)
            )
            Text(
                text = stringResource(R.string.keep_awake_chip_active),
                style = MaterialTheme.typography.labelSmall,
                fontWeight = FontWeight.SemiBold,
                color = palette.successText,
                maxLines = 1
            )
        }
    }
}

@Composable
private fun AidenRunOnActionRow(
    icon: ImageVector,
    title: String,
    subtitle: String?,
    onClick: () -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val interaction = remember { MutableInteractionSource() }
    Row(
        modifier = modifier
            .fillMaxWidth()
            .heightIn(min = 52.dp)
            .clip(AidenShape.Button)
            .tactilePress(interaction, targetScale = 0.99f)
            .clickable(
                role = Role.Button,
                interactionSource = interaction,
                indication = ripple(),
                onClick = onClick
            )
            .padding(horizontal = 12.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp)
    ) {
        Box(
            modifier = Modifier.size(28.dp),
            contentAlignment = Alignment.Center
        ) {
            Icon(
                imageVector = icon,
                contentDescription = null,
                tint = palette.foreground,
                modifier = Modifier.size(22.dp)
            )
        }
        Column(
            modifier = Modifier.weight(1f),
            verticalArrangement = Arrangement.spacedBy(2.dp)
        ) {
            Text(
                text = title,
                style = MaterialTheme.typography.bodyLarge,
                fontWeight = FontWeight.SemiBold,
                color = palette.foreground
            )
            if (subtitle != null) {
                Text(
                    text = subtitle,
                    style = MaterialTheme.typography.bodySmall,
                    color = palette.secondary
                )
            }
        }
    }
}

private fun runOnToneColor(tone: AidenRunOnTone, palette: AidenPalette): Color =
    when (tone) {
        AidenRunOnTone.SUCCESS -> palette.success
        AidenRunOnTone.WARNING -> palette.warning
        AidenRunOnTone.DANGER -> palette.danger
        AidenRunOnTone.NEUTRAL -> palette.secondary
    }
