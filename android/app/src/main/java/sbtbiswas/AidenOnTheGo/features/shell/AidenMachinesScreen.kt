package sbtbiswas.AidenOnTheGo.features.shell

import androidx.annotation.StringRes
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.Crossfade
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.snap
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Edit
import androidx.compose.material.icons.filled.MoreVert
import androidx.compose.material.icons.outlined.Add
import androidx.compose.material.icons.outlined.CheckCircle
import androidx.compose.material.icons.outlined.DataUsage
import androidx.compose.material.icons.outlined.DeleteOutline
import androidx.compose.material.icons.outlined.ErrorOutline
import androidx.compose.material.icons.outlined.Laptop
import androidx.compose.material.icons.outlined.Refresh
import androidx.compose.material.icons.outlined.Schedule
import androidx.compose.material.icons.outlined.SwapHoriz
import androidx.compose.material.icons.outlined.Tune
import androidx.compose.material.icons.outlined.WifiOff
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.BottomSheetDefaults
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TextField
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.features.remote.AidenConnectionState
import sbtbiswas.AidenOnTheGo.features.remote.AidenHostRegistry
import sbtbiswas.AidenOnTheGo.features.remote.AidenHostSummaryState
import sbtbiswas.AidenOnTheGo.features.remote.AidenRemoteCoordinator
import sbtbiswas.AidenOnTheGo.features.remote.pairing
import sbtbiswas.AidenOnTheGo.features.settings.AidenSettingsDefaults
import sbtbiswas.AidenOnTheGo.features.settings.AidenSettingsGroup
import sbtbiswas.AidenOnTheGo.features.settings.AidenSettingsMessageRow
import sbtbiswas.AidenOnTheGo.features.settings.AidenSettingsScaffold
import sbtbiswas.AidenOnTheGo.features.settings.AidenSettingsSwitchRow
import sbtbiswas.AidenOnTheGo.features.settings.AidenSettingsValueRow
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineArt
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineFinish
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineIcon
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineKind
import sbtbiswas.AidenOnTheGo.features.shared.AidenStillBottomSheet
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenKeepAwakeAccess
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenKeepAwakeController
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenKeepAwakeRow
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenKeepAwakeState
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenKeepAwakeStatusChip
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenRemoteClientKeepAwakeTransport
import sbtbiswas.AidenOnTheGo.features.workspaces.aidenKeepAwakeDisabledReason
import sbtbiswas.AidenOnTheGo.models.AidenInstallation
import sbtbiswas.AidenOnTheGo.models.AidenKeepAwakeStatus
import sbtbiswas.AidenOnTheGo.models.AidenMachineAppearancePref
import sbtbiswas.AidenOnTheGo.models.AidenMachinePreferencesStore
import sbtbiswas.AidenOnTheGo.models.AidenServer
import sbtbiswas.AidenOnTheGo.models.AidenServerHost
import sbtbiswas.AidenOnTheGo.navigation.LocalAidenShowsUpNavigation
import sbtbiswas.AidenOnTheGo.config.AidenPalette
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability
import sbtbiswas.AidenOnTheGo.ui.theme.AidenDialogConfirmButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenDialogDismissButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenEmptyState
import sbtbiswas.AidenOnTheGo.ui.theme.AidenGroupCard
import sbtbiswas.AidenOnTheGo.ui.theme.AidenMotion
import sbtbiswas.AidenOnTheGo.ui.theme.AidenPrimaryButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenShape
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTonalButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenUi
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReadableWidth
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import sbtbiswas.AidenOnTheGo.ui.theme.aidenTextFieldColors
import sbtbiswas.AidenOnTheGo.ui.theme.rememberAidenFullSheetState
import sbtbiswas.AidenOnTheGo.ui.theme.tactilePress
import java.time.Duration
import java.time.Instant
import java.util.Locale

/** Host-scoped identity: two machines can hold the same object id. */
data class AidenHostObjectId(
    val instanceId: String,
    val deviceId: String,
    val objectId: String
) : Comparable<AidenHostObjectId> {
    override fun compareTo(other: AidenHostObjectId): Int {
        val instance = instanceId.compareTo(other.instanceId)
        if (instance != 0) return instance
        val device = deviceId.compareTo(other.deviceId)
        if (device != 0) return device
        return objectId.compareTo(other.objectId)
    }
}

/** Which paired computers the unified tabs list. */
sealed interface AidenUnifiedMachineFilter {
    data object All : AidenUnifiedMachineFilter

    data class Machine(val instanceId: String) : AidenUnifiedMachineFilter

    fun matches(instanceId: String): Boolean = when (this) {
        All -> true
        is Machine -> this.instanceId == instanceId
    }

    /** The selected machine id, or null for All. */
    val machineId: String?
        get() = (this as? Machine)?.instanceId

    /** Falls back to All when the chosen computer is no longer available. */
    fun settled(availableInstanceIds: Collection<String>): AidenUnifiedMachineFilter =
        if (this is Machine && instanceId !in availableInstanceIds) All else this
}

enum class AidenMachineStatus(
    @param:StringRes val titleRes: Int,
    val tone: AidenMachineStatusTone
) {
    ONLINE(R.string.machine_status_online, AidenMachineStatusTone.SUCCESS),
    CONNECTING(R.string.machine_status_connecting, AidenMachineStatusTone.WARNING),
    OFFLINE(R.string.machine_status_offline, AidenMachineStatusTone.NEUTRAL),
    NEEDS_PAIRING(R.string.machine_status_needs_pairing, AidenMachineStatusTone.DANGER),
    REVOKED(R.string.machine_status_revoked, AidenMachineStatusTone.DANGER)
}

enum class AidenMachineStatusTone { SUCCESS, WARNING, NEUTRAL, DANGER }

enum class AidenEndpointType(@param:StringRes val titleRes: Int) {
    TAILSCALE(R.string.machine_transport_tailscale),
    LOCAL_NETWORK(R.string.machine_transport_local_network)
}

fun aidenEndpointType(endpoint: String): AidenEndpointType {
    val host = try {
        java.net.URI(endpoint).host
    } catch (_: Exception) {
        null
    }?.lowercase(Locale.ROOT) ?: return AidenEndpointType.LOCAL_NETWORK
    return if (host.endsWith(".ts.net")) AidenEndpointType.TAILSCALE else AidenEndpointType.LOCAL_NETWORK
}

/** A computer's kind and finish on this phone. */
data class AidenMachineLook(
    val kind: AidenMachineKind,
    val finish: AidenMachineFinish
)

@Composable
fun rememberAidenMachinePreferencesStore(): AidenMachinePreferencesStore {
    val appContext = LocalContext.current.applicationContext
    val store = remember(appContext) { AidenMachinePreferencesStore(appContext.filesDir) }
    DisposableEffect(store) {
        onDispose { store.close() }
    }
    return store
}

/** Collapses whitespace runs to one space and trims, matching the iOS edit draft. */
fun aidenNormalizedMachineName(text: String): String {
    val out = StringBuilder(text.length)
    var pendingSpace = false
    for (character in text) {
        if (character.isWhitespace()) {
            if (out.isNotEmpty()) pendingSpace = true
        } else {
            if (pendingSpace) {
                out.append(' ')
                pendingSpace = false
            }
            out.append(character)
        }
    }
    return out.toString()
}

/** What a computer's edit sheet holds: the typed name and the chosen look. */
data class AidenMachineEditDraft(
    val originalName: String,
    val ownName: String? = null,
    val originalLook: AidenMachineLook? = null,
    val text: String = if (ownName == originalName) "" else originalName,
    val look: AidenMachineLook? = originalLook
) {
    val normalized: String get() = aidenNormalizedMachineName(text)

    val isTooLong: Boolean get() = normalized.codePointCount(0, normalized.length) > MAX_LENGTH

    /** The name Save sends: what was typed, or the computer's own name when blank. */
    val savedName: String?
        get() = normalized.ifEmpty { ownName?.takeIf { it.isNotEmpty() } }

    val canSave: Boolean
        get() {
            if (isTooLong) return false
            val name = savedName ?: return false
            return name != originalName || look != originalLook
        }

    companion object {
        const val MAX_LENGTH = 40
    }
}

/** What one machine is called and how it is drawn around its rows. */
data class AidenMachineLabel(
    val instanceId: String,
    val name: String,
    val kind: AidenMachineKind,
    val finish: AidenMachineFinish
)

data class AidenMachineOfflineLabel(
    val label: AidenMachineLabel,
    val isReconnecting: Boolean = false
)

/**
 * The machines a tab draws around its rows, in pairing order. [visible] drops
 * machines hidden from the Inbox; [tabMachines] keeps every paired, non-revoked
 * machine because hiding only covers the Inbox.
 */
data class AidenMachineRoster(
    val labels: Map<String, AidenMachineLabel> = emptyMap(),
    val visible: List<AidenMachineLabel> = emptyList(),
    val offline: List<AidenMachineOfflineLabel> = emptyList(),
    val online: Int = 0,
    val total: Int = 0,
    val tabMachines: List<AidenMachineLabel> = emptyList()
) {
    val showsStrip: Boolean get() = aidenMachineStripShown(visible)
    val showsTabStrip: Boolean get() = aidenMachineStripShown(tabMachines)
    val offlineIds: Set<String> get() = offline.mapTo(mutableSetOf()) { it.label.instanceId }

    fun searchChip(instanceId: String): AidenMachineLabel? =
        if (visible.size > 1) labels[instanceId] else null

    fun searchMachineName(instanceId: String, fallback: String?): String? =
        labels[instanceId]?.name ?: fallback

    companion object {
        fun from(rows: List<AidenMachineRow>): AidenMachineRoster {
            val labelsById = rows.associate { row ->
                val labelName = if (row.identitySuffix != null) {
                    "${row.name} (${row.identitySuffix})"
                } else {
                    row.name
                }
                row.id to AidenMachineLabel(
                    instanceId = row.id,
                    name = labelName,
                    kind = row.kind,
                    finish = row.finish
                )
            }
            val tabRows = rows.filter { it.status != AidenMachineStatus.REVOKED }
            val tabLabels = tabRows.mapNotNull { labelsById[it.id] }
            val visibleLabels = tabRows.filter { !it.isHidden }.mapNotNull { labelsById[it.id] }
            val offlineLabels = tabRows
                .filter { it.status != AidenMachineStatus.ONLINE }
                .mapNotNull { row ->
                    labelsById[row.id]?.let { AidenMachineOfflineLabel(it, row.isReconnecting) }
                }
            return AidenMachineRoster(
                labels = labelsById,
                visible = visibleLabels,
                offline = offlineLabels,
                online = tabRows.count { it.status == AidenMachineStatus.ONLINE },
                total = rows.size,
                tabMachines = tabLabels
            )
        }
    }
}

fun aidenMachineStripShown(labels: List<AidenMachineLabel>): Boolean = labels.size >= 2

/** One machine's live connection facts. */
data class AidenMachineConnectionInfo(
    val installation: AidenInstallation,
    val status: AidenMachineStatus = AidenMachineStatus.OFFLINE,
    val isReconnecting: Boolean = false,
    val server: AidenServer? = null,
    val workspaceCount: Int = 0,
    val openChats: Int = 0,
    val activeRunCount: Int = 0
)

/** Maps one host registry summary to the live connection facts the Machines surfaces draw. */
fun aidenMachineConnectionInfo(summary: AidenHostSummaryState): AidenMachineConnectionInfo {
    val status = when {
        summary.isRevoked -> AidenMachineStatus.REVOKED
        summary.connectionState == AidenConnectionState.CONNECTED -> AidenMachineStatus.ONLINE
        summary.connectionState == AidenConnectionState.CONNECTING -> AidenMachineStatus.CONNECTING
        summary.connectionState == AidenConnectionState.NEEDS_PAIRING -> AidenMachineStatus.NEEDS_PAIRING
        summary.connectionIssue?.pairAgain == true -> AidenMachineStatus.NEEDS_PAIRING
        else -> AidenMachineStatus.OFFLINE
    }
    return AidenMachineConnectionInfo(
        installation = summary.installation,
        status = status,
        isReconnecting = status == AidenMachineStatus.CONNECTING,
        server = summary.serverInfo,
        workspaceCount = summary.workspaces.size,
        openChats = summary.chats.size,
        activeRunCount = summary.activeRunCount
    )
}

/** One line on the Machines page and the shared machine chrome. */
data class AidenMachineRow(
    val id: String,
    val installation: AidenInstallation,
    val ownName: String,
    val name: String,
    val identitySuffix: String?,
    val kind: AidenMachineKind,
    val finish: AidenMachineFinish,
    val isHidden: Boolean,
    val isSelected: Boolean,
    val status: AidenMachineStatus,
    val isReconnecting: Boolean,
    val endpoint: String,
    val transport: AidenEndpointType,
    val lastConnectedAt: Instant?,
    val workspaceCount: Int,
    val host: AidenServerHost?,
    val appVersion: String? = null,
    val openChats: Int = 0,
    val activeRunCount: Int = 0
) {
    val offersReconnect: Boolean
        get() = status != AidenMachineStatus.REVOKED && status != AidenMachineStatus.NEEDS_PAIRING

    val canReconnect: Boolean get() = offersReconnect && !isReconnecting

    val offersReconnectNow: Boolean get() = offersReconnect && status != AidenMachineStatus.ONLINE
}

/**
 * Builds the Machines rows from connection facts and the phone-local preferences.
 * Duplicate display names get the last four characters of their instance id, so
 * a row is tellable apart even before a rename.
 */
fun aidenMachineRows(
    connections: List<AidenMachineConnectionInfo>,
    preferences: Map<String, AidenMachineAppearancePref>,
    activeInstanceId: String?
): List<AidenMachineRow> {
    val names = connections.map { connection ->
        preferences[connection.installation.instanceId]?.nameOverride ?: connection.installation.name
    }
    return connections.mapIndexed { index, connection ->
        val installation = connection.installation
        val prefs = preferences[installation.instanceId] ?: AidenMachineAppearancePref()
        val name = names[index]
        val sharedName = names.withIndex().any { (otherIndex, otherName) ->
            otherIndex != index && otherName.equals(name, ignoreCase = true)
        }
        AidenMachineRow(
            id = installation.instanceId,
            installation = installation,
            ownName = installation.name,
            name = name,
            identitySuffix = if (sharedName) installation.instanceId.takeLast(4).lowercase(Locale.ROOT) else null,
            kind = prefs.kind,
            finish = prefs.finish,
            isHidden = prefs.isHidden,
            isSelected = activeInstanceId == installation.instanceId,
            status = connection.status,
            isReconnecting = connection.isReconnecting,
            endpoint = installation.endpoint,
            transport = aidenEndpointType(installation.endpoint),
            lastConnectedAt = installation.lastConnectedAt,
            workspaceCount = connection.workspaceCount,
            host = connection.server?.host,
            appVersion = connection.server?.appVersion,
            openChats = connection.openChats,
            activeRunCount = connection.activeRunCount
        )
    }
}

/** Pure machine-page facts, with localized connection text supplied by the caller. */
enum class AidenMachineFactKind {
    CONNECTION,
    WORKSPACES,
    OPEN_CHATS,
    LAST_SEEN,
    VERSION
}

data class AidenMachineFact(val kind: AidenMachineFactKind, val value: String)

object AidenMachineDetailFacts {
    fun facts(
        row: AidenMachineRow,
        openChats: Int?,
        transportLabel: String,
        lastSeenLabel: String
    ): List<AidenMachineFact> {
        val facts = mutableListOf(
            AidenMachineFact(AidenMachineFactKind.CONNECTION, transportLabel),
            AidenMachineFact(AidenMachineFactKind.WORKSPACES, row.workspaceCount.toString())
        )
        if (openChats != null) {
            facts += AidenMachineFact(AidenMachineFactKind.OPEN_CHATS, openChats.toString())
        }
        facts += AidenMachineFact(AidenMachineFactKind.LAST_SEEN, lastSeenLabel)
        row.appVersion?.takeIf { it.isNotBlank() }?.let { version ->
            facts += AidenMachineFact(AidenMachineFactKind.VERSION, version)
        }
        return facts
    }

    /** The name to save from the edit sheet: nil when it is the computer's own name. */
    fun nameOverride(name: String, ownName: String): String? =
        if (name == ownName) null else name
}

/** What this phone can do with a paired computer, in display order. */
enum class AidenMachineCapability(@param:StringRes val titleRes: Int) {
    CHATS(R.string.machines_cap_chats),
    SEND_MESSAGES(R.string.machines_cap_send_messages),
    BOTS(R.string.machines_cap_bots),
    CHANGE_BOTS(R.string.machines_cap_change_bots),
    WORKSPACES(R.string.machines_cap_workspaces),
    MANAGE_WORKSPACES(R.string.machines_cap_manage_workspaces),
    FILES(R.string.machines_cap_files),
    CHANGE_FILES(R.string.machines_cap_change_files),
    GIT(R.string.machines_cap_git),
    CHANGE_GIT(R.string.machines_cap_change_git),
    SCHEDULES(R.string.machines_cap_schedules),
    CHANGE_SCHEDULES(R.string.machines_cap_change_schedules),
    LIVE_VOICE(R.string.machines_cap_live_voice)
}

fun aidenMachineCapabilities(installation: AidenInstallation): List<AidenMachineCapability> = buildList {
    if (installation.hasNegotiatedAccess(AidenRemoteCapability.CHAT_READ)) add(AidenMachineCapability.CHATS)
    if (installation.hasNegotiatedAccess(AidenRemoteCapability.CHAT_WRITE)) add(AidenMachineCapability.SEND_MESSAGES)
    if (installation.hasNegotiatedAccess(AidenRemoteCapability.BOT_READ)) add(AidenMachineCapability.BOTS)
    if (installation.hasNegotiatedAccess(AidenRemoteCapability.BOT_WRITE)) add(AidenMachineCapability.CHANGE_BOTS)
    if (installation.hasNegotiatedAccess(AidenRemoteCapability.WORKSPACE_READ)) add(AidenMachineCapability.WORKSPACES)
    if (installation.hasNegotiatedAccess(AidenRemoteCapability.WORKSPACE_MANAGE)) add(AidenMachineCapability.MANAGE_WORKSPACES)
    if (installation.hasNegotiatedAccess(AidenRemoteCapability.FILES_READ)) add(AidenMachineCapability.FILES)
    if (installation.hasNegotiatedAccess(AidenRemoteCapability.FILES_WRITE)) add(AidenMachineCapability.CHANGE_FILES)
    if (installation.hasNegotiatedAccess(AidenRemoteCapability.GIT_READ)) add(AidenMachineCapability.GIT)
    if (installation.hasNegotiatedAccess(AidenRemoteCapability.GIT_WRITE)) add(AidenMachineCapability.CHANGE_GIT)
    if (installation.hasNegotiatedAccess(AidenRemoteCapability.SCHEDULE_READ)) add(AidenMachineCapability.SCHEDULES)
    if (installation.hasNegotiatedAccess(AidenRemoteCapability.SCHEDULE_WRITE)) add(AidenMachineCapability.CHANGE_SCHEDULES)
    if (installation.hasNegotiatedAccess(AidenRemoteCapability.LIVE_VOICE)) add(AidenMachineCapability.LIVE_VOICE)
}

/** Where the first-seen finish comes from: the least-worn finish in assignment order. */
fun aidenNextFinish(existing: Collection<AidenMachineAppearancePref>): AidenMachineFinish {
    val worn = existing.groupingBy { it.finish }.eachCount()
    val order = AidenMachineFinish.assignmentOrder
    val fewest = order.minOf { worn[it] ?: 0 }
    return order.first { (worn[it] ?: 0) == fewest }
}

/** A secondary form of the duration line used for machine recency, in the Inbox's compact style. */
fun aidenLastConnectionAgo(lastConnectedAt: Instant?, now: Instant): String? {
    if (lastConnectedAt == null) return null
    val duration = Duration.between(lastConnectedAt, now)
    if (duration.isNegative) return "<1m"
    val minutes = duration.toMinutes()
    if (minutes < 1) return "<1m"
    if (minutes < 60) return "${minutes}m"
    val hours = minutes / 60
    if (hours < 24) return "${hours}h"
    return "${hours / 24}d"
}

/** Horizontal machine chips: All, then one per machine, with a status dot on each. */
@Composable
fun AidenUnifiedMachineStrip(
    labels: List<AidenMachineLabel>,
    offlineIds: Set<String>,
    filter: AidenUnifiedMachineFilter,
    onFilterChange: (AidenUnifiedMachineFilter) -> Unit,
    modifier: Modifier = Modifier
) {
    if (!aidenMachineStripShown(labels)) return
    val palette = AidenTheme.palette
    val allComputers = stringResource(R.string.machines_filter_all_cd)
    val offlineLabel = stringResource(R.string.machine_status_offline)
    Row(
        modifier = modifier
            .fillMaxWidth()
            .horizontalScroll(rememberScrollState())
            .padding(horizontal = 16.dp),
        horizontalArrangement = Arrangement.spacedBy(10.dp),
        verticalAlignment = Alignment.CenterVertically
    ) {
        AidenMachineFilterChip(
            label = stringResource(R.string.chats_segment_all),
            selected = filter == AidenUnifiedMachineFilter.All,
            spokenName = allComputers,
            onClick = { onFilterChange(AidenUnifiedMachineFilter.All) }
        )
        labels.forEach { label ->
            val isOffline = label.instanceId in offlineIds
            AidenMachineFilterChip(
                selected = filter == AidenUnifiedMachineFilter.Machine(label.instanceId),
                spokenName = stringResource(R.string.machine_on_cd, label.name),
                stateDescription = if (isOffline) offlineLabel else null,
                onClick = { onFilterChange(AidenUnifiedMachineFilter.Machine(label.instanceId)) }
            ) {
                AidenMachineIcon(
                    kind = label.kind,
                    finish = label.finish,
                    size = 22.dp,
                    isOnline = null,
                    modifier = Modifier.clearAndSetSemantics { }
                )
                Box(
                    modifier = Modifier.size(7.dp),
                    contentAlignment = Alignment.Center
                ) {
                    Canvas(Modifier.size(7.dp)) {
                        if (isOffline) {
                            drawCircle(
                                color = palette.secondary,
                                style = Stroke(width = 1.5.dp.toPx())
                            )
                        } else {
                            drawCircle(color = palette.success)
                        }
                    }
                }
                Text(
                    text = label.name,
                    style = MaterialTheme.typography.labelLarge,
                    fontWeight = if (filter == AidenUnifiedMachineFilter.Machine(label.instanceId)) FontWeight.SemiBold else FontWeight.Medium,
                    color = if (filter == AidenUnifiedMachineFilter.Machine(label.instanceId)) palette.accentFill.content else palette.foreground,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.widthIn(max = 180.dp)
                )
            }
        }
    }
}

@Composable
private fun AidenMachineFilterChip(
    label: String? = null,
    selected: Boolean,
    spokenName: String,
    stateDescription: String? = null,
    onClick: () -> Unit,
    content: (@Composable () -> Unit)? = null
) {
    val palette = AidenTheme.palette
    Surface(
        shape = CircleShape,
        color = if (selected) palette.accentFill.fill else palette.raised,
        contentColor = if (selected) palette.accentFill.content else palette.foreground,
        modifier = Modifier
            .heightIn(min = 48.dp)
            .selectable(selected = selected, role = Role.RadioButton, onClick = onClick)
            .semantics {
                contentDescription = spokenName
                if (stateDescription != null) this.stateDescription = stateDescription
            }
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            modifier = Modifier
                .clearAndSetSemantics { }
                .padding(horizontal = 14.dp, vertical = 8.dp)
        ) {
            if (content != null) {
                content()
            } else if (label != null) {
                Text(
                    text = label,
                    style = MaterialTheme.typography.labelLarge,
                    fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium,
                    color = if (selected) palette.accentFill.content else palette.foreground,
                    maxLines = 1
                )
            }
        }
    }
}

/** Section header for one computer in a unified tab: icon, online dot, and name. */
@Composable
fun AidenUnifiedMachineSectionHeader(
    label: AidenMachineLabel,
    status: AidenMachineStatus,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        modifier = modifier
            .fillMaxWidth()
            .padding(horizontal = 20.dp, vertical = 4.dp)
            .semantics { heading() }
    ) {
        AidenMachineIcon(
            kind = label.kind,
            finish = label.finish,
            size = 24.dp,
            isOnline = status == AidenMachineStatus.ONLINE,
            modifier = Modifier.clearAndSetSemantics { }
        )
        Text(
            text = label.name,
            style = MaterialTheme.typography.titleSmall,
            fontWeight = FontWeight.SemiBold,
            color = palette.foreground,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis
        )
    }
}

/** What a machine's section says when its list is not live. */
@Composable
fun aidenMachineSectionStatusText(
    status: AidenMachineStatus,
    savedListName: String
): String? = when (status) {
    AidenMachineStatus.ONLINE -> null
    AidenMachineStatus.CONNECTING -> stringResource(R.string.machine_section_connecting)
    AidenMachineStatus.OFFLINE -> stringResource(R.string.machine_section_offline_saved, savedListName)
    AidenMachineStatus.NEEDS_PAIRING -> stringResource(R.string.machine_section_needs_pairing, savedListName)
    AidenMachineStatus.REVOKED -> stringResource(R.string.machine_section_revoked, savedListName)
}

@Composable
fun AidenUnifiedMachineSectionStatus(
    status: AidenMachineStatus,
    savedListName: String,
    modifier: Modifier = Modifier
) {
    val text = aidenMachineSectionStatusText(status, savedListName) ?: return
    Text(
        text = text,
        style = MaterialTheme.typography.bodySmall,
        color = AidenTheme.palette.secondary,
        modifier = modifier.padding(horizontal = 20.dp, vertical = 2.dp)
    )
}

/** A filled primary action sized for the shell's 48dp touch target. */
@Composable
fun AidenShellPrimaryAction(
    text: String,
    icon: androidx.compose.ui.graphics.vector.ImageVector,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true
) {
    val palette = AidenTheme.palette
    Surface(
        onClick = onClick,
        enabled = enabled,
        shape = AidenShape.Button,
        color = if (enabled) palette.accentFill.fill else palette.accentFill.fill.copy(alpha = 0.38f),
        contentColor = if (enabled) palette.accentFill.content else palette.accentFill.content.copy(alpha = 0.7f),
        modifier = modifier
            .heightIn(min = 48.dp)
            .semantics { role = Role.Button }
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp, Alignment.CenterHorizontally),
            modifier = Modifier.padding(horizontal = 14.dp, vertical = 10.dp)
        ) {
            Icon(icon, contentDescription = null, modifier = Modifier.size(18.dp))
            Text(text, style = MaterialTheme.typography.labelLarge, maxLines = 1)
        }
    }
}

/** A quiet tonal action sized for the shell's 48dp touch target. */
@Composable
fun AidenShellTonalAction(
    text: String,
    icon: androidx.compose.ui.graphics.vector.ImageVector,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true
) {
    val palette = AidenTheme.palette
    val ink = if (enabled) palette.foreground else palette.secondary.copy(alpha = 0.38f)
    Surface(
        onClick = onClick,
        enabled = enabled,
        shape = AidenShape.Button,
        color = MaterialTheme.colorScheme.surfaceContainerHigh,
        contentColor = ink,
        modifier = modifier
            .heightIn(min = 48.dp)
            .semantics { role = Role.Button }
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp, Alignment.CenterHorizontally),
            modifier = Modifier.padding(horizontal = 14.dp, vertical = 10.dp)
        ) {
            Icon(icon, contentDescription = null, tint = ink, modifier = Modifier.size(18.dp))
            Text(text, style = MaterialTheme.typography.labelLarge, color = ink, maxLines = 1)
        }
    }
}

/** Square filled icon action (the prominent + for New Bot / New Chat). */
@Composable
fun AidenShellIconAction(
    icon: androidx.compose.ui.graphics.vector.ImageVector,
    contentDescription: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    primary: Boolean = true
) {
    val palette = AidenTheme.palette
    val fill = when {
        primary && enabled -> palette.accentFill.fill
        primary -> palette.accentFill.fill.copy(alpha = 0.38f)
        else -> MaterialTheme.colorScheme.surfaceContainerHigh
    }
    val ink = when {
        primary && enabled -> palette.accentFill.content
        primary -> palette.accentFill.content.copy(alpha = 0.7f)
        enabled -> palette.foreground
        else -> palette.secondary.copy(alpha = 0.38f)
    }
    Surface(
        onClick = onClick,
        enabled = enabled,
        shape = AidenShape.Button,
        color = fill,
        contentColor = ink,
        modifier = modifier
            .size(48.dp)
            .semantics { role = Role.Button }
    ) {
        Box(contentAlignment = Alignment.Center) {
            Icon(icon, contentDescription = contentDescription, tint = ink, modifier = Modifier.size(22.dp))
        }
    }
}

/**
 * Every paired computer, its connection and local identity. Tapping a row opens
 * its detail page (through [onOpenMachine] when supplied, else in place).
 */
@Composable
fun AidenMachinesScreen(
    coordinator: AidenRemoteCoordinator,
    modifier: Modifier = Modifier,
    preferences: AidenMachinePreferencesStore = rememberAidenMachinePreferencesStore(),
    onNavigateBack: (() -> Unit)? = null,
    onAddComputer: () -> Unit = {},
    onOpenMachine: ((String) -> Unit)? = null,
    onOpenUsage: ((String) -> Unit)? = null,
    onOpenScheduledTasks: ((String) -> Unit)? = null,
    onPairAgain: ((String) -> Unit)? = null,
    hostRegistry: AidenHostRegistry? = null
) {
    var localDetailId by rememberSaveable { mutableStateOf<String?>(null) }
    if (onOpenMachine == null && localDetailId != null) {
        val detailId = localDetailId ?: ""
        AidenMachineDetailScreen(
            instanceId = detailId,
            coordinator = coordinator,
            preferences = preferences,
            onNavigateBack = { localDetailId = null },
            onOpenUsage = onOpenUsage?.let { callback -> { callback(detailId) } },
            onOpenScheduledTasks = onOpenScheduledTasks?.let { callback -> { callback(detailId) } },
            onPairAgain = onPairAgain?.let { callback -> { callback(detailId) } },
            onRemoved = { localDetailId = null },
            modifier = modifier,
            hostRegistry = hostRegistry
        )
        return
    }
    AidenMachinesList(
        coordinator = coordinator,
        preferences = preferences,
        onNavigateBack = onNavigateBack,
        onAddComputer = onAddComputer,
        onOpenMachine = onOpenMachine ?: { localDetailId = it },
        onOpenUsage = onOpenUsage,
        onOpenScheduledTasks = onOpenScheduledTasks,
        onPairAgain = onPairAgain,
        modifier = modifier,
        hostRegistry = hostRegistry
    )
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun AidenMachinesList(
    coordinator: AidenRemoteCoordinator,
    preferences: AidenMachinePreferencesStore,
    onNavigateBack: (() -> Unit)?,
    onAddComputer: () -> Unit,
    onOpenMachine: (String) -> Unit,
    onOpenUsage: ((String) -> Unit)?,
    onOpenScheduledTasks: ((String) -> Unit)?,
    onPairAgain: ((String) -> Unit)?,
    modifier: Modifier = Modifier,
    hostRegistry: AidenHostRegistry? = null
) {
    val palette = AidenTheme.palette
    val installations by coordinator.installationStore.installations.collectAsStateWithLifecycle()
    val activeId by coordinator.installationStore.activeInstallationId.collectAsStateWithLifecycle()
    val connectionState by coordinator.connectionState.collectAsStateWithLifecycle()
    val connectionIssue by coordinator.connectionIssue.collectAsStateWithLifecycle()
    val serverInfo by coordinator.serverInfo.collectAsStateWithLifecycle()
    val workspaces by coordinator.workspaces.collectAsStateWithLifecycle()
    val preferencesSnapshot by preferences.snapshot.collectAsStateWithLifecycle()
    val storedPreferences = preferencesSnapshot.machines
    val isBusy by coordinator.isMutating.collectAsStateWithLifecycle()
    val activeClient by coordinator.client.collectAsStateWithLifecycle()
    val installationIds = remember(installations) { installations.map { it.instanceId } }
    val hostStates = rememberHostStates(hostRegistry)
    val hostSummaries = remember(hostStates) { hostStates.associateBy { it.instanceId } }
    val defaultRunOnId = preferencesSnapshot.defaultRunOnInstanceId ?: activeId

    LaunchedEffect(preferences, installationIds) {
        preferences.awaitLoaded()
        installationIds.forEach { preferences.preferences(it) }
    }

    val cachedKeepAwakeStates = rememberMachineKeepAwakeStates(coordinator, installations)
    val registryKeepAwakeStates = rememberRegistryKeepAwakeStates(
        coordinator = coordinator,
        hostRegistry = hostRegistry,
        hostStates = hostStates,
        excludeInstanceId = activeId
    )
    val activeInstallation = installations.firstOrNull { it.id == activeId }
    val activeOnline = connectionState == AidenConnectionState.CONNECTED && activeClient != null
    val activeHost = serverInfo?.host
    val activeCanReadSchedules = activeInstallation?.hasNegotiatedAccess(AidenRemoteCapability.SCHEDULE_READ) == true
    val activeKeepAwakeController = remember(activeId) { coordinator.keepAwakeController() }
    val activeKeepAwakeState by activeKeepAwakeController.state.collectAsStateWithLifecycle()
    val activeKeepAwakeTransport = remember(activeClient, activeOnline, activeHost, activeCanReadSchedules) {
        val client = activeClient
        if (client != null && AidenKeepAwakeAccess.canAsk(activeHost, activeOnline, activeCanReadSchedules)) {
            AidenRemoteClientKeepAwakeTransport(client)
        } else null
    }
    LaunchedEffect(activeId, activeOnline, activeHost, activeCanReadSchedules, activeKeepAwakeState.status == null) {
        if (activeId != null && (activeOnline || activeKeepAwakeController.current.status == null)) {
            activeKeepAwakeController.load(
                computerId = activeId,
                deviceId = activeInstallation?.deviceId,
                transport = activeKeepAwakeTransport
            )
        }
    }
    val keepAwakeStates = buildMap {
        putAll(cachedKeepAwakeStates)
        putAll(registryKeepAwakeStates)
        if (activeId != null && activeKeepAwakeState.showsRow) put(activeId, activeKeepAwakeState)
    }

    val rows = remember(
        installations,
        activeId,
        connectionState,
        connectionIssue,
        serverInfo,
        workspaces,
        storedPreferences,
        hostSummaries,
        defaultRunOnId
    ) {
        val connections = installations.map { installation ->
            hostSummaries[installation.instanceId]?.let(::aidenMachineConnectionInfo)
                ?: run {
                    val isActive = installation.instanceId == activeId
                    val status = if (isActive) {
                        when (connectionState) {
                            AidenConnectionState.CONNECTED -> AidenMachineStatus.ONLINE
                            AidenConnectionState.CONNECTING -> AidenMachineStatus.CONNECTING
                            AidenConnectionState.OFFLINE ->
                                if (connectionIssue?.pairAgain == true) AidenMachineStatus.NEEDS_PAIRING else AidenMachineStatus.OFFLINE
                            AidenConnectionState.NEEDS_PAIRING -> AidenMachineStatus.NEEDS_PAIRING
                        }
                    } else {
                        AidenMachineStatus.OFFLINE
                    }
                    AidenMachineConnectionInfo(
                        installation = installation,
                        status = status,
                        isReconnecting = status == AidenMachineStatus.CONNECTING,
                        server = if (isActive) serverInfo else null,
                        workspaceCount = if (isActive) workspaces.size else 0
                    )
                }
        }
        aidenMachineRows(connections, storedPreferences, defaultRunOnId)
    }

    var pendingRemovalId by remember { mutableStateOf<String?>(null) }
    var menuFor by remember { mutableStateOf<String?>(null) }
    val pendingRemovalRow = rows.firstOrNull { it.id == pendingRemovalId }

    fun reconnect(id: String) {
        if (hostRegistry != null) {
            hostRegistry.refresh(id)
            return
        }
        if (id == coordinator.activeInstanceId) {
            coordinator.refreshClient()
        } else {
            coordinator.installationStore.setActiveInstallation(id)
            coordinator.refreshClient()
        }
    }

    Scaffold(
        modifier = modifier,
        containerColor = palette.canvas,
        topBar = {
            TopAppBar(
                title = { Text(stringResource(R.string.machines_title)) },
                navigationIcon = {
                    if (onNavigateBack != null && LocalAidenShowsUpNavigation.current) {
                        IconButton(onClick = onNavigateBack) {
                            Icon(
                                Icons.AutoMirrored.Filled.ArrowBack,
                                contentDescription = stringResource(R.string.action_back),
                                tint = palette.foreground
                            )
                        }
                    }
                },
                colors = TopAppBarDefaults.topAppBarColors(
                    containerColor = palette.canvas,
                    titleContentColor = palette.foreground,
                    navigationIconContentColor = palette.foreground
                )
            )
        }
    ) { padding ->
        LazyColumn(
            modifier = Modifier
                .fillMaxSize()
                .padding(padding)
                .aidenReadableWidth(),
            contentPadding = PaddingValues(start = 16.dp, end = 16.dp, top = 8.dp, bottom = 32.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp)
        ) {
            if (rows.isEmpty()) {
                item(key = "empty") {
                    AidenEmptyState(
                        icon = Icons.Outlined.Laptop,
                        title = stringResource(R.string.machines_empty_title),
                        body = stringResource(R.string.machines_empty_body),
                        action = {
                            AidenPrimaryButton(
                                text = stringResource(R.string.machines_add_computer),
                                onClick = onAddComputer,
                                leadingIcon = Icons.Outlined.Add
                            )
                        }
                    )
                }
            } else {
                item(key = "machines") {
                    Column(verticalArrangement = Arrangement.spacedBy(AidenShape.GroupGap)) {
                        rows.forEachIndexed { index, row ->
                            AidenMachineListRowCard(
                                row = row,
                                index = index,
                                count = rows.size,
                                keepAwakeState = keepAwakeStates[row.id],
                                menuOpen = menuFor == row.id,
                                onMenuOpenChange = { open -> menuFor = if (open) row.id else null },
                                onOpen = { onOpenMachine(row.id) },
                                onReconnect = { menuFor = null; reconnect(row.id) },
                                onPairAgain = onPairAgain?.let { callback -> { menuFor = null; callback(row.id) } },
                                onRemove = { menuFor = null; pendingRemovalId = row.id }
                            )
                        }
                    }
                }
                item(key = "footnote") {
                    Text(
                        text = stringResource(R.string.machines_footnote),
                        style = MaterialTheme.typography.bodySmall,
                        color = palette.secondary,
                        modifier = Modifier.padding(horizontal = 4.dp, vertical = 2.dp)
                    )
                }
            }
            item(key = "add") {
                AidenGroupCard(
                    index = 0,
                    count = 1,
                    onClick = onAddComputer,
                    contentPadding = PaddingValues(horizontal = 16.dp, vertical = 14.dp)
                ) {
                    Surface(
                        shape = CircleShape,
                        color = MaterialTheme.colorScheme.surfaceContainerHigh,
                        modifier = Modifier.size(36.dp)
                    ) {
                        Box(contentAlignment = Alignment.Center) {
                            Icon(
                                Icons.Outlined.Add,
                                contentDescription = null,
                                tint = palette.foreground,
                                modifier = Modifier.size(20.dp)
                            )
                        }
                    }
                    Column(Modifier.weight(1f)) {
                        Text(
                            text = stringResource(R.string.machines_add_computer),
                            style = MaterialTheme.typography.bodyLarge,
                            color = palette.foreground
                        )
                        Text(
                            text = stringResource(R.string.machines_add_computer_supporting),
                            style = MaterialTheme.typography.bodySmall,
                            color = palette.secondary
                        )
                    }
                }
            }
            if (rows.isNotEmpty() && (onOpenUsage != null || onOpenScheduledTasks != null)) {
                item(key = "shortcuts") {
                    AidenSettingsGroup(title = null) {
                        if (onOpenUsage != null) {
                            row {
                                AidenSettingsValueRow(
                                    headline = stringResource(R.string.machines_open_usage),
                                    leadingIcon = Icons.Outlined.DataUsage,
                                    onClick = { onOpenUsage(defaultRunOnId ?: rows.first().id) }
                                )
                            }
                        }
                        if (onOpenScheduledTasks != null) {
                            row {
                                AidenSettingsValueRow(
                                    headline = stringResource(R.string.machines_open_scheduled),
                                    leadingIcon = Icons.Outlined.Schedule,
                                    onClick = { onOpenScheduledTasks(defaultRunOnId ?: rows.first().id) }
                                )
                            }
                        }
                    }
                }
            }
        }
    }

    pendingRemovalRow?.let { row ->
        val message = buildString {
            append(stringResource(R.string.machines_remove_message))
            if (installations.size == 1) {
                append(' ').append(stringResource(R.string.machines_remove_only_suffix))
            } else if (row.isSelected) {
                append(' ').append(stringResource(R.string.machines_remove_default_suffix))
            }
        }
        AlertDialog(
            onDismissRequest = { pendingRemovalId = null },
            shape = AidenShape.Dialog,
            containerColor = palette.raised,
            titleContentColor = palette.foreground,
            textContentColor = palette.secondary,
            title = { Text(stringResource(R.string.machines_remove_title, row.name)) },
            text = { Text(message) },
            confirmButton = {
                AidenDialogConfirmButton(
                    text = stringResource(R.string.machines_remove_confirm),
                    destructive = true,
                    enabled = !isBusy,
                    onClick = {
                        pendingRemovalId = null
                        coordinator.removeInstallation(row.id)
                    }
                )
            },
            dismissButton = {
                AidenDialogDismissButton(
                    text = stringResource(R.string.action_cancel),
                    onClick = { pendingRemovalId = null }
                )
            }
        )
    }
}

@Composable
private fun rememberHostStates(hostRegistry: AidenHostRegistry?): List<AidenHostSummaryState> {
    if (hostRegistry == null) return emptyList()
    return hostRegistry.hostStates.collectAsStateWithLifecycle().value
}

@Composable
private fun rememberRegistryKeepAwakeStates(
    coordinator: AidenRemoteCoordinator,
    hostRegistry: AidenHostRegistry?,
    hostStates: List<AidenHostSummaryState>,
    excludeInstanceId: String?
): Map<String, AidenKeepAwakeState> {
    if (hostRegistry == null) return emptyMap()
    val targets = hostStates
        .filter { it.isOnline && it.instanceId != excludeInstanceId }
        .map { state ->
        val installation = state.installation
        val canAsk = AidenKeepAwakeAccess.canAsk(
            host = state.serverInfo?.host,
            isOnline = true,
            canReadSchedule = installation.hasNegotiatedAccess(AidenRemoteCapability.SCHEDULE_READ)
        )
        val client = if (canAsk) hostRegistry.connection(state.instanceId)?.client else null
        state.instanceId to (installation.deviceId to client)
    }
    val key = targets.joinToString("|") { (instanceId, pair) ->
        "$instanceId:${pair.first}:${System.identityHashCode(pair.second)}"
    }
    var states by remember(hostRegistry) { mutableStateOf<Map<String, AidenKeepAwakeState>>(emptyMap()) }
    LaunchedEffect(key) {
        if (targets.isEmpty()) {
            states = emptyMap()
            return@LaunchedEffect
        }
        val loaded = coroutineScope {
            targets.map { (instanceId, pair) ->
                val (deviceId, client) = pair
                async {
                    val controller = AidenKeepAwakeController(
                        snapshotCache = coordinator.readSnapshotCache,
                        canPersist = {
                            coordinator.installationStore.installations.value.any {
                                it.instanceId == instanceId && it.deviceId == deviceId
                            }
                        }
                    )
                    try {
                        controller.load(
                            computerId = instanceId,
                            deviceId = deviceId,
                            transport = client?.let(::AidenRemoteClientKeepAwakeTransport)
                        )
                        instanceId to controller.current
                    } finally {
                        controller.close()
                    }
                }
            }.map { it.await() }.toMap()
        }
        states = loaded
    }
    return states
}

@Composable
private fun rememberMachineKeepAwakeStates(
    coordinator: AidenRemoteCoordinator,
    installations: List<AidenInstallation>
): Map<String, AidenKeepAwakeState> {
    val cache = coordinator.readSnapshotCache
    val keys = remember(installations) { installations.map { it.instanceId to it.deviceId } }
    var states by remember { mutableStateOf<Map<String, AidenKeepAwakeState>>(emptyMap()) }
    LaunchedEffect(keys) {
        val loaded = withContext(Dispatchers.IO) {
            keys.associate { (instanceId, deviceId) ->
                val status = cache.load(
                    instanceId,
                    AidenKeepAwakeController.snapshotKey(deviceId),
                    AidenKeepAwakeStatus.serializer()
                )
                instanceId to AidenKeepAwakeState(status = status, isUnavailable = status?.supported == false)
            }
        }
        states = loaded
    }
    return states
}

@Composable
private fun AidenMachineListRowCard(
    row: AidenMachineRow,
    index: Int,
    count: Int,
    keepAwakeState: AidenKeepAwakeState?,
    menuOpen: Boolean,
    onMenuOpenChange: (Boolean) -> Unit,
    onOpen: () -> Unit,
    onReconnect: () -> Unit,
    onPairAgain: (() -> Unit)?,
    onRemove: () -> Unit
) {
    val palette = AidenTheme.palette
    val statusTitle = stringResource(row.status.titleRes)
    val transportTitle = stringResource(row.transport.titleRes)
    val toneColor = when (row.status.tone) {
        AidenMachineStatusTone.SUCCESS -> palette.success
        AidenMachineStatusTone.WARNING -> palette.warning
        AidenMachineStatusTone.NEUTRAL -> palette.secondary
        AidenMachineStatusTone.DANGER -> palette.danger
    }
    val toneText = when (row.status.tone) {
        AidenMachineStatusTone.SUCCESS -> palette.successText
        AidenMachineStatusTone.WARNING -> palette.warningText
        AidenMachineStatusTone.NEUTRAL -> palette.secondary
        AidenMachineStatusTone.DANGER -> palette.dangerText
    }
    val lastConnection = aidenMachineLastConnectionText(row.lastConnectedAt)
    val menuDescription = stringResource(R.string.machines_more_options, row.name)

    AidenGroupCard(
        index = index,
        count = count,
        onClick = onOpen,
        contentPadding = PaddingValues(horizontal = 14.dp, vertical = 12.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp)
    ) {
        AidenMachineIcon(
            kind = row.kind,
            finish = row.finish,
            size = 40.dp,
            isOnline = row.status == AidenMachineStatus.ONLINE
        )
        Column(
            modifier = Modifier.weight(1f),
            verticalArrangement = Arrangement.spacedBy(2.dp)
        ) {
            Text(
                text = row.name,
                style = MaterialTheme.typography.bodyLarge,
                fontWeight = FontWeight.SemiBold,
                color = palette.foreground,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis
            )
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                Icon(
                    imageVector = when (row.status) {
                        AidenMachineStatus.ONLINE -> Icons.Outlined.CheckCircle
                        AidenMachineStatus.CONNECTING -> Icons.Outlined.Refresh
                        AidenMachineStatus.OFFLINE -> Icons.Outlined.WifiOff
                        AidenMachineStatus.NEEDS_PAIRING, AidenMachineStatus.REVOKED -> Icons.Outlined.ErrorOutline
                    },
                    contentDescription = null,
                    tint = toneColor,
                    modifier = Modifier.size(14.dp)
                )
                Text(
                    text = stringResource(R.string.machines_status_pair, statusTitle, transportTitle),
                    style = MaterialTheme.typography.bodySmall,
                    color = toneText,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis
                )
            }
            if (row.status != AidenMachineStatus.ONLINE) {
                Text(
                    text = lastConnection,
                    style = MaterialTheme.typography.labelSmall,
                    color = palette.secondary,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
            }
            if (row.isHidden) {
                Text(
                    text = stringResource(R.string.machine_hidden_note),
                    style = MaterialTheme.typography.labelSmall,
                    color = palette.secondary
                )
            }
            if (row.identitySuffix != null) {
                Text(
                    text = stringResource(R.string.machine_identity_suffix, row.identitySuffix),
                    style = MaterialTheme.typography.labelSmall,
                    fontFamily = FontFamily.Monospace,
                    color = palette.secondary
                )
            }
            if (keepAwakeState != null && keepAwakeState.showsRow) {
                AidenKeepAwakeStatusChip(
                    state = keepAwakeState,
                    modifier = Modifier.padding(top = 4.dp)
                )
            }
        }
        if (row.isSelected) {
            Icon(
                Icons.Filled.Check,
                contentDescription = stringResource(R.string.machine_default_computer),
                tint = palette.secondary,
                modifier = Modifier.size(18.dp)
            )
        }
        Box {
            IconButton(
                onClick = { onMenuOpenChange(true) },
                modifier = Modifier.size(48.dp)
            ) {
                Icon(
                    Icons.Filled.MoreVert,
                    contentDescription = menuDescription,
                    tint = palette.secondary,
                    modifier = Modifier.size(20.dp)
                )
            }
            DropdownMenu(
                expanded = menuOpen,
                onDismissRequest = { onMenuOpenChange(false) },
                containerColor = palette.raised
            ) {
                if (row.offersReconnectNow) {
                    DropdownMenuItem(
                        text = { Text(stringResource(R.string.machines_reconnect)) },
                        leadingIcon = { Icon(Icons.Outlined.Refresh, contentDescription = null) },
                        enabled = row.canReconnect,
                        onClick = onReconnect,
                        modifier = Modifier.heightIn(min = 48.dp)
                    )
                }
                if (onPairAgain != null && (row.status == AidenMachineStatus.NEEDS_PAIRING || row.status == AidenMachineStatus.REVOKED)) {
                    DropdownMenuItem(
                        text = { Text(stringResource(R.string.machines_pair_again)) },
                        leadingIcon = { Icon(Icons.Outlined.SwapHoriz, contentDescription = null) },
                        onClick = onPairAgain,
                        modifier = Modifier.heightIn(min = 48.dp)
                    )
                }
                DropdownMenuItem(
                    text = { Text(stringResource(R.string.machines_remove_computer), color = palette.dangerText) },
                    leadingIcon = { Icon(Icons.Outlined.DeleteOutline, contentDescription = null, tint = palette.dangerText) },
                    onClick = onRemove,
                    modifier = Modifier.heightIn(min = 48.dp)
                )
            }
        }
    }
}

/** "Last connected 2h", or "Never connected", in the compact Inbox duration style. */
@Composable
fun aidenMachineLastConnectionText(lastConnectedAt: Instant?, now: Instant = Instant.now()): String {
    val ago = aidenLastConnectionAgo(lastConnectedAt, now)
    return if (ago == null) {
        stringResource(R.string.machine_never_connected)
    } else {
        stringResource(R.string.machine_last_connected, ago)
    }
}

/**
 * One computer's page: its pixel art, status, connection facts, default Run-On
 * toggle, hide-from-Inbox toggle, keep-awake switch, look-and-name edit sheet,
 * shortcuts, capability summary, and Remove Computer at the bottom.
 */
@Composable
fun AidenMachineDetailScreen(
    instanceId: String,
    coordinator: AidenRemoteCoordinator,
    onNavigateBack: () -> Unit,
    modifier: Modifier = Modifier,
    preferences: AidenMachinePreferencesStore = rememberAidenMachinePreferencesStore(),
    onOpenUsage: (() -> Unit)? = null,
    onOpenScheduledTasks: (() -> Unit)? = null,
    onPairAgain: (() -> Unit)? = null,
    onRemoved: () -> Unit = onNavigateBack,
    openChats: Int? = null,
    hostRegistry: AidenHostRegistry? = null
) {
    val palette = AidenTheme.palette
    val showsUpNavigation = LocalAidenShowsUpNavigation.current
    val installations by coordinator.installationStore.installations.collectAsStateWithLifecycle()
    val activeId by coordinator.installationStore.activeInstallationId.collectAsStateWithLifecycle()
    val connectionState by coordinator.connectionState.collectAsStateWithLifecycle()
    val connectionIssue by coordinator.connectionIssue.collectAsStateWithLifecycle()
    val serverInfo by coordinator.serverInfo.collectAsStateWithLifecycle()
    val workspaces by coordinator.workspaces.collectAsStateWithLifecycle()
    val preferencesSnapshot by preferences.snapshot.collectAsStateWithLifecycle()
    val storedPreferences = preferencesSnapshot.machines
    val isBusy by coordinator.isMutating.collectAsStateWithLifecycle()
    val activeClient by coordinator.client.collectAsStateWithLifecycle()
    val installation = installations.firstOrNull { it.id == instanceId }
    val hostStates = rememberHostStates(hostRegistry)
    val hostSummaries = remember(hostStates) { hostStates.associateBy { it.instanceId } }
    val defaultRunOnId = preferencesSnapshot.defaultRunOnInstanceId ?: activeId

    val installationIds = remember(installations) { installations.map { it.instanceId } }
    LaunchedEffect(preferences, installationIds) {
        preferences.awaitLoaded()
        installationIds.forEach { preferences.preferences(it) }
    }

    val rows = remember(
        installations,
        activeId,
        connectionState,
        connectionIssue,
        serverInfo,
        workspaces,
        storedPreferences,
        hostSummaries,
        defaultRunOnId
    ) {
        val connections = installations.map { item ->
            hostSummaries[item.instanceId]?.let(::aidenMachineConnectionInfo)
                ?: run {
                    val isActive = item.instanceId == activeId
                    val status = if (isActive) {
                        when (connectionState) {
                            AidenConnectionState.CONNECTED -> AidenMachineStatus.ONLINE
                            AidenConnectionState.CONNECTING -> AidenMachineStatus.CONNECTING
                            AidenConnectionState.OFFLINE ->
                                if (connectionIssue?.pairAgain == true) AidenMachineStatus.NEEDS_PAIRING else AidenMachineStatus.OFFLINE
                            AidenConnectionState.NEEDS_PAIRING -> AidenMachineStatus.NEEDS_PAIRING
                        }
                    } else {
                        AidenMachineStatus.OFFLINE
                    }
                    AidenMachineConnectionInfo(
                        installation = item,
                        status = status,
                        isReconnecting = status == AidenMachineStatus.CONNECTING,
                        server = if (isActive) serverInfo else null,
                        workspaceCount = if (isActive) workspaces.size else 0
                    )
                }
        }
        aidenMachineRows(connections, storedPreferences, defaultRunOnId)
    }
    val row = rows.firstOrNull { it.id == instanceId }

    var editing by rememberSaveable { mutableStateOf(false) }
    var showRemove by rememberSaveable { mutableStateOf(false) }
    var menuOpen by remember { mutableStateOf(false) }
    var now by remember { mutableStateOf(Instant.now()) }
    LaunchedEffect(Unit) {
        while (true) {
            delay(60_000)
            now = Instant.now()
        }
    }

    if (row == null) {
        AidenSettingsScaffold(
            title = stringResource(R.string.machines_detail_missing_title),
            onNavigateBack = if (showsUpNavigation) onNavigateBack else null,
            modifier = modifier
        ) {
            item(key = "missing") {
                AidenEmptyState(
                    icon = Icons.Outlined.Laptop,
                    title = stringResource(R.string.machines_not_found_title),
                    body = stringResource(R.string.machines_not_found_body)
                )
            }
        }
        return
    }

    val isActiveMachine = row.installation.instanceId == coordinator.activeInstanceId
    val registryState = hostSummaries[instanceId]
    val registryConnection = hostRegistry?.connection(instanceId)
    val usesRegistry = hostRegistry != null && registryState != null
    val isOnline = if (usesRegistry) {
        row.status == AidenMachineStatus.ONLINE
    } else {
        row.status == AidenMachineStatus.ONLINE && isActiveMachine
    }
    val host = if (usesRegistry) row.host else if (isActiveMachine) serverInfo?.host else null
    val liveClient = when {
        usesRegistry -> registryConnection?.client ?: if (isActiveMachine) activeClient else null
        isActiveMachine -> activeClient
        else -> null
    }
    val canReadSchedules = row.installation.hasNegotiatedAccess(AidenRemoteCapability.SCHEDULE_READ)
    val canWriteSchedules = row.installation.hasNegotiatedAccess(AidenRemoteCapability.SCHEDULE_WRITE)
    val pairing = row.installation.pairing
    val keepAwake = remember(instanceId, pairing, isActiveMachine, registryConnection) {
        registryConnection?.keepAwakeController
            ?: if (isActiveMachine) coordinator.keepAwakeController()
            else coordinator.keepAwakeController(pairing)
    }
    val keepAwakeState by keepAwake.state.collectAsStateWithLifecycle()
    val keepAwakeTransport = remember(liveClient, isOnline, host, canReadSchedules) {
        if (liveClient != null && AidenKeepAwakeAccess.canAsk(host, isOnline, canReadSchedules)) {
            AidenRemoteClientKeepAwakeTransport(liveClient)
        } else {
            null
        }
    }
    val canChangeKeepAwake = AidenKeepAwakeAccess.canChange(host, isOnline, canReadSchedules, canWriteSchedules)
    val keepAwakeDisabledReason = aidenKeepAwakeDisabledReason(isOnline, canChangeKeepAwake)
    val keepAwakeKey = "${row.id}|$isOnline|${host?.platform}-${host?.kind}|$canReadSchedules|${liveClient != null}"
    LaunchedEffect(keepAwake, keepAwakeKey) {
        if (isOnline || keepAwake.current.status == null) {
            keepAwake.load(
                computerId = row.id,
                deviceId = row.installation.deviceId,
                transport = keepAwakeTransport
            )
        }
    }

    fun switchDefault() {
        if (isBusy || row.isSelected) return
        preferences.setDefaultRunOn(row.id)
        if (coordinator.activeInstanceId != row.id) {
            coordinator.installationStore.setActiveInstallation(row.id)
            coordinator.refreshClient()
        }
    }

    val statusTitle = stringResource(row.status.titleRes)
    val reconnectingLabel = stringResource(R.string.machines_reconnecting_cd)
    val lastConnection = aidenMachineLastConnectionText(row.lastConnectedAt, now)
    val statusLine = if (row.status == AidenMachineStatus.ONLINE || row.status == AidenMachineStatus.CONNECTING) {
        statusTitle
    } else {
        stringResource(R.string.machines_status_pair, statusTitle, lastConnection)
    }
    val lastSeenText = if (row.status == AidenMachineStatus.ONLINE) {
        stringResource(R.string.machines_last_seen_now)
    } else {
        lastConnection
    }
    val transportLabel = stringResource(row.transport.titleRes)
    val liveOpenChats = openChats ?: if (usesRegistry) row.openChats else null
    val facts = AidenMachineDetailFacts.facts(row, liveOpenChats, transportLabel, lastSeenText)
    val toneColor = when (row.status.tone) {
        AidenMachineStatusTone.SUCCESS -> palette.success
        AidenMachineStatusTone.WARNING -> palette.warning
        AidenMachineStatusTone.NEUTRAL -> palette.secondary
        AidenMachineStatusTone.DANGER -> palette.danger
    }
    val capabilities = remember(row.installation) { aidenMachineCapabilities(row.installation) }
    val lookSummary = stringResource(
        R.string.machines_look_summary,
        stringResource(row.kind.titleRes),
        stringResource(row.finish.titleRes)
    )
    val removeMessage = buildString {
        append(stringResource(R.string.machines_remove_message))
        if (installations.size == 1) {
            append(' ').append(stringResource(R.string.machines_remove_only_suffix))
        } else if (row.isSelected) {
            append(' ').append(stringResource(R.string.machines_remove_default_suffix))
        }
    }

    AidenSettingsScaffold(
        title = row.name,
        onNavigateBack = if (showsUpNavigation) onNavigateBack else null,
        modifier = modifier,
        actions = {
            Box {
                IconButton(
                    onClick = { menuOpen = true },
                    modifier = Modifier.size(48.dp)
                ) {
                    Icon(
                        Icons.Filled.MoreVert,
                        contentDescription = stringResource(R.string.action_more_options),
                        tint = palette.foreground
                    )
                }
                DropdownMenu(
                    expanded = menuOpen,
                    onDismissRequest = { menuOpen = false },
                    containerColor = palette.raised
                ) {
                    DropdownMenuItem(
                        text = { Text(stringResource(R.string.action_edit)) },
                        leadingIcon = { Icon(Icons.Filled.Edit, contentDescription = null) },
                        onClick = {
                            menuOpen = false
                            editing = true
                        },
                        modifier = Modifier.heightIn(min = 48.dp)
                    )
                    if (row.isSelected) {
                        DropdownMenuItem(
                            text = { Text(stringResource(R.string.machine_default_computer)) },
                            leadingIcon = { Icon(Icons.Filled.Check, contentDescription = null) },
                            onClick = {},
                            enabled = false,
                            modifier = Modifier.heightIn(min = 48.dp)
                        )
                    } else {
                        DropdownMenuItem(
                            text = { Text(stringResource(R.string.machines_make_default)) },
                            leadingIcon = { Icon(Icons.Outlined.SwapHoriz, contentDescription = null) },
                            enabled = !isBusy && row.status != AidenMachineStatus.CONNECTING,
                            onClick = {
                                menuOpen = false
                                switchDefault()
                            },
                            modifier = Modifier.heightIn(min = 48.dp)
                        )
                    }
                }
            }
        }
    ) {
        item(key = "hero") {
            Surface(
                color = palette.raised,
                shape = MaterialTheme.shapes.large,
                modifier = Modifier.fillMaxWidth()
            ) {
                Column(
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                    modifier = Modifier.padding(horizontal = 20.dp, vertical = 20.dp)
                ) {
                    AidenMachineIcon(
                        kind = row.kind,
                        finish = row.finish,
                        size = 88.dp,
                        isOnline = null
                    )
                    Text(
                        text = row.name,
                        style = MaterialTheme.typography.headlineSmall,
                        fontWeight = FontWeight.SemiBold,
                        color = palette.foreground,
                        textAlign = TextAlign.Center
                    )
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp)
                    ) {
                        Box(
                            modifier = Modifier
                                .size(8.dp)
                                .clip(CircleShape)
                                .background(toneColor)
                        )
                        Text(
                            text = statusLine,
                            style = MaterialTheme.typography.bodySmall,
                            color = palette.secondary,
                            textAlign = TextAlign.Center
                        )
                    }
                }
            }
        }
        item(key = "details") {
            AidenSettingsGroup(title = stringResource(R.string.machines_details_title)) {
                facts.forEach { fact ->
                    row(dividerInset = AidenSettingsDefaults.DividerInset) {
                        AidenSettingsValueRow(
                            headline = stringResource(
                                when (fact.kind) {
                                    AidenMachineFactKind.CONNECTION -> R.string.machines_fact_connection
                                    AidenMachineFactKind.WORKSPACES -> R.string.machines_fact_workspaces
                                    AidenMachineFactKind.OPEN_CHATS -> R.string.machines_fact_open_chats
                                    AidenMachineFactKind.LAST_SEEN -> R.string.machines_fact_last_seen
                                    AidenMachineFactKind.VERSION -> R.string.machines_fact_version
                                }
                            ),
                            value = fact.value
                        )
                    }
                }
                if (row.offersReconnectNow) {
                    row(dividerInset = AidenSettingsDefaults.DividerInset) {
                        AidenSettingsValueRow(
                            headline = stringResource(R.string.machines_reconnect),
                            onClick = if (row.canReconnect) {
                                {
                                    if (hostRegistry != null) {
                                        hostRegistry.refresh(row.id)
                                    } else if (row.id == coordinator.activeInstanceId) {
                                        coordinator.refreshClient()
                                    } else {
                                        coordinator.installationStore.setActiveInstallation(row.id)
                                        coordinator.refreshClient()
                                    }
                                }
                            } else null,
                            trailing = {
                                if (row.isReconnecting) {
                                    CircularProgressIndicator(
                                        strokeWidth = 2.dp,
                                        modifier = Modifier
                                            .size(18.dp)
                                            .semantics {
                                                contentDescription = reconnectingLabel
                                            }
                                    )
                                } else if (row.canReconnect) {
                                    Icon(
                                        Icons.AutoMirrored.Filled.KeyboardArrowRight,
                                        contentDescription = null
                                    )
                                }
                            }
                        )
                    }
                }
                if (row.status == AidenMachineStatus.NEEDS_PAIRING || row.status == AidenMachineStatus.REVOKED) {
                    row(dividerInset = AidenSettingsDefaults.DividerInset) {
                        AidenSettingsValueRow(
                            headline = stringResource(R.string.machines_pair_again),
                            onClick = onPairAgain,
                            trailing = {
                                if (onPairAgain != null) {
                                    Icon(
                                        Icons.AutoMirrored.Filled.KeyboardArrowRight,
                                        contentDescription = null
                                    )
                                }
                            }
                        )
                    }
                }
            }
        }
        item(key = "customize") {
            AidenSettingsGroup(title = null) {
                row(dividerInset = AidenSettingsDefaults.DividerInset) {
                    AidenSettingsValueRow(
                        headline = stringResource(R.string.machines_customize),
                        value = lookSummary,
                        leadingIcon = Icons.Outlined.Tune,
                        onClick = { editing = true }
                    )
                }
            }
        }
        item(key = "default") {
            AidenSettingsGroup(title = null, footer = stringResource(R.string.machines_default_supporting)) {
                row(dividerInset = AidenSettingsDefaults.DividerInset) {
                    AidenSettingsSwitchRow(
                        headline = stringResource(R.string.machine_default_computer),
                        checked = row.isSelected,
                        onCheckedChange = { checked ->
                            if (checked && !row.isSelected) switchDefault()
                        },
                        enabled = !row.isSelected && !isBusy && row.status != AidenMachineStatus.CONNECTING
                    )
                }
            }
        }
        item(key = "hidden") {
            val reduceMotion = aidenReduceMotion()
            Column(modifier = Modifier.fillMaxWidth()) {
                AidenSettingsGroup(title = null, footer = stringResource(R.string.machines_hide_inbox_footer)) {
                    row(dividerInset = AidenSettingsDefaults.DividerInset) {
                        AidenSettingsSwitchRow(
                            headline = stringResource(R.string.machines_hide_inbox),
                            checked = row.isHidden,
                            onCheckedChange = { hidden -> preferences.update(row.id) { it.copy(isHidden = hidden) } }
                        )
                    }
                }
                AnimatedVisibility(
                    visible = keepAwakeState.showsRow,
                    enter = if (reduceMotion) {
                        fadeIn(snap())
                    } else {
                        fadeIn(AidenMotion.short(false)) + expandVertically(AidenMotion.spatial(false))
                    },
                    exit = if (reduceMotion) {
                        fadeOut(snap())
                    } else {
                        fadeOut(AidenMotion.short(false)) + shrinkVertically(AidenMotion.spatial(false))
                    }
                ) {
                    Box(modifier = Modifier.padding(top = AidenSettingsDefaults.GroupSpacing)) {
                        AidenSettingsGroup(title = null) {
                            row(dividerInset = 0.dp) {
                                AidenKeepAwakeRow(
                                    state = keepAwakeState,
                                    onEnabledChange = { enabled -> keepAwake.setEnabled(enabled, keepAwakeTransport) },
                                    enabled = canChangeKeepAwake,
                                    disabledReason = keepAwakeDisabledReason
                                )
                            }
                        }
                    }
                }
            }
        }
        if (onOpenUsage != null || onOpenScheduledTasks != null) {
            item(key = "shortcuts") {
                AidenSettingsGroup(title = null) {
                    if (onOpenUsage != null) {
                        row(dividerInset = AidenSettingsDefaults.DividerInsetWithIcon) {
                            AidenSettingsValueRow(
                                headline = stringResource(R.string.machines_open_usage),
                                leadingIcon = Icons.Outlined.DataUsage,
                                onClick = onOpenUsage
                            )
                        }
                    }
                    if (onOpenScheduledTasks != null) {
                        row(dividerInset = AidenSettingsDefaults.DividerInsetWithIcon) {
                            AidenSettingsValueRow(
                                headline = stringResource(R.string.machines_open_scheduled),
                                leadingIcon = Icons.Outlined.Schedule,
                                onClick = onOpenScheduledTasks
                            )
                        }
                    }
                }
            }
        }
        item(key = "capabilities") {
            AidenSettingsGroup(
                title = stringResource(R.string.machines_capabilities_title),
                footer = null
            ) {
                if (capabilities.isNotEmpty()) {
                    row(dividerInset = 0.dp) {
                        Column(
                            modifier = Modifier.padding(horizontal = 16.dp, vertical = 14.dp),
                            verticalArrangement = Arrangement.spacedBy(8.dp)
                        ) {
                            capabilities.chunked(2).forEach { pair ->
                                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                    pair.forEach { capability ->
                                        AidenCapabilityChip(
                                            text = stringResource(capability.titleRes),
                                            modifier = Modifier.weight(1f)
                                        )
                                    }
                                    if (pair.size == 1) Spacer(Modifier.weight(1f))
                                }
                            }
                        }
                    }
                } else {
                    row(dividerInset = AidenSettingsDefaults.DividerInset) {
                        AidenSettingsMessageRow(
                            text = stringResource(R.string.machines_capabilities_empty)
                        )
                    }
                }
            }
        }
        item(key = "remove") {
            AidenTonalButton(
                text = stringResource(R.string.machines_remove_computer),
                onClick = { showRemove = true },
                destructive = true,
                enabled = !isBusy,
                modifier = Modifier
                    .fillMaxWidth()
                    .heightIn(min = 48.dp)
            )
        }
    }

    if (editing) {
        val look = AidenMachineLook(row.kind, row.finish)
        AidenMachineEditSheet(
            name = row.name,
            ownName = row.ownName,
            look = look,
            onSave = { name, newLook ->
                val nameOverride = AidenMachineDetailFacts.nameOverride(name, row.ownName)
                preferences.update(row.id) { prefs ->
                    var next = prefs.copy(nameOverride = nameOverride)
                    if (newLook != null) {
                        if (newLook.kind != row.kind) next = next.copy(kind = newLook.kind)
                        if (newLook.finish != row.finish) next = next.copy(finish = newLook.finish)
                    }
                    next
                }
                editing = false
            },
            onCancel = { editing = false }
        )
    }

    if (showRemove) {
        AlertDialog(
            onDismissRequest = { showRemove = false },
            shape = AidenShape.Dialog,
            containerColor = palette.raised,
            titleContentColor = palette.foreground,
            textContentColor = palette.secondary,
            title = { Text(stringResource(R.string.machines_remove_title, row.name)) },
            text = { Text(removeMessage) },
            confirmButton = {
                AidenDialogConfirmButton(
                    text = stringResource(R.string.machines_remove_confirm),
                    destructive = true,
                    enabled = !isBusy,
                    onClick = {
                        showRemove = false
                        coordinator.removeInstallation(row.id)
                        onRemoved()
                    }
                )
            },
            dismissButton = {
                AidenDialogDismissButton(
                    text = stringResource(R.string.action_cancel),
                    onClick = { showRemove = false }
                )
            }
        )
    }
}

@Composable
private fun AidenCapabilityChip(text: String, modifier: Modifier = Modifier) {
    val palette = AidenTheme.palette
    Surface(
        color = MaterialTheme.colorScheme.surfaceContainerHigh,
        shape = CircleShape,
        modifier = modifier
    ) {
        Text(
            text = text,
            style = MaterialTheme.typography.labelMedium,
            color = palette.foreground,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.padding(horizontal = 12.dp, vertical = 6.dp)
        )
    }
}

/**
 * A computer's edit sheet: live pixel-art preview, name field, device kind and
 * finish choices. Motionless under Reduce Motion via [AidenStillBottomSheet].
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AidenMachineEditSheet(
    name: String,
    onSave: (String, AidenMachineLook?) -> Unit,
    onCancel: () -> Unit,
    modifier: Modifier = Modifier,
    ownName: String? = null,
    look: AidenMachineLook? = null
) {
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    val sheetState = rememberAidenFullSheetState()
    val body: @Composable () -> Unit = {
        AidenMachineEditSheetBody(
            name = name,
            ownName = ownName,
            look = look,
            onSave = onSave,
            onCancel = onCancel,
            modifier = modifier
        )
    }
    if (reduceMotion) {
        AidenStillBottomSheet(
            onDismiss = onCancel,
            containerColor = palette.raised,
            showsDragHandle = true
        ) { body() }
    } else {
        ModalBottomSheet(
            onDismissRequest = onCancel,
            sheetState = sheetState,
            containerColor = palette.raised,
            dragHandle = { BottomSheetDefaults.DragHandle() }
        ) { body() }
    }
}

@Composable
private fun AidenMachineEditSheetBody(
    name: String,
    ownName: String?,
    look: AidenMachineLook?,
    onSave: (String, AidenMachineLook?) -> Unit,
    onCancel: () -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    var draft by remember(name, ownName, look) {
        mutableStateOf(AidenMachineEditDraft(originalName = name, ownName = ownName, originalLook = look))
    }
    val previewLook = draft.look ?: AidenMachineLook(AidenMachineKind.IMAC, AidenMachineFinish.SILVER)
    val previewLabel = stringResource(
        R.string.machines_edit_look_cd,
        stringResource(previewLook.kind.titleRes),
        stringResource(previewLook.finish.titleRes)
    )
    val nameFooter = when {
        draft.isTooLong -> pluralStringResource(
            R.plurals.machines_edit_name_too_long,
            AidenMachineEditDraft.MAX_LENGTH,
            AidenMachineEditDraft.MAX_LENGTH
        )
        ownName != null -> stringResource(R.string.machines_edit_name_own_footer, ownName)
        else -> null
    }
    val ownNamePlaceholder = ownName ?: stringResource(R.string.machines_edit_name_placeholder)
    val nameFieldDescription = stringResource(R.string.machines_edit_name_placeholder)

    fun save() {
        if (!draft.canSave) return
        val saved = draft.savedName ?: return
        onSave(saved, draft.look)
    }

    Column(
        modifier = modifier
            .fillMaxWidth()
            .imePadding()
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 8.dp)
        ) {
            TextButton(onClick = onCancel, modifier = Modifier.heightIn(min = 48.dp)) {
                Text(stringResource(R.string.action_cancel), color = palette.foreground)
            }
            Text(
                text = stringResource(R.string.machines_edit_title),
                style = MaterialTheme.typography.titleMedium,
                fontWeight = FontWeight.SemiBold,
                color = palette.foreground,
                textAlign = TextAlign.Center,
                modifier = Modifier.weight(1f)
            )
            TextButton(
                onClick = ::save,
                enabled = draft.canSave,
                colors = ButtonDefaults.textButtonColors(contentColor = palette.accentText),
                modifier = Modifier.heightIn(min = 48.dp)
            ) {
                Text(stringResource(R.string.action_save))
            }
        }
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .verticalScroll(rememberScrollState())
                .padding(horizontal = 16.dp)
                .padding(bottom = 24.dp),
            verticalArrangement = Arrangement.spacedBy(18.dp)
        ) {
            Column(
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(top = 4.dp)
            ) {
                val reduceMotion = aidenReduceMotion()
                val animatedFinishInk by animateColorAsState(
                    targetValue = finishTextColor(previewLook.finish, palette),
                    animationSpec = AidenMotion.nonSpatial(reduceMotion),
                    label = "machine_edit_preview_finish_ink"
                )
                Crossfade(
                    targetState = previewLook,
                    animationSpec = AidenMotion.short(reduceMotion),
                    label = "machine_edit_preview_icon"
                ) { targetLook ->
                    AidenMachineIcon(
                        kind = targetLook.kind,
                        finish = targetLook.finish,
                        size = 64.dp,
                        isOnline = null,
                        contentDescription = if (draft.look == null) previewLabel else null
                    )
                }
                if (draft.look != null) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.Center,
                        modifier = Modifier.clearAndSetSemantics {
                            contentDescription = previewLabel
                        }
                    ) {
                        Text(
                            text = stringResource(previewLook.kind.titleRes),
                            style = MaterialTheme.typography.bodyLarge,
                            fontWeight = FontWeight.SemiBold,
                            color = palette.foreground
                        )
                        Text(
                            text = stringResource(R.string.machines_edit_look_separator),
                            style = MaterialTheme.typography.bodyLarge,
                            color = palette.secondary
                        )
                        Text(
                            text = stringResource(previewLook.finish.titleRes),
                            style = MaterialTheme.typography.bodyLarge,
                            fontWeight = FontWeight.SemiBold,
                            color = animatedFinishInk
                        )
                    }
                }
            }
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(
                    text = stringResource(R.string.machines_edit_name_section),
                    style = MaterialTheme.typography.titleSmall,
                    fontWeight = FontWeight.SemiBold,
                    color = palette.foreground,
                    modifier = Modifier.semantics { heading() }
                )
                TextField(
                    value = draft.text,
                    onValueChange = { draft = draft.copy(text = it) },
                    singleLine = true,
                    placeholder = { Text(ownNamePlaceholder, color = palette.secondary) },
                    textStyle = MaterialTheme.typography.bodyLarge.copy(color = palette.foreground),
                    colors = aidenTextFieldColors(),
                    keyboardOptions = KeyboardOptions(
                        capitalization = KeyboardCapitalization.Words,
                        autoCorrectEnabled = false,
                        imeAction = ImeAction.Done
                    ),
                    keyboardActions = KeyboardActions(onDone = { save() }),
                    modifier = Modifier
                        .fillMaxWidth()
                        .heightIn(min = 56.dp)
                        .semantics { contentDescription = nameFieldDescription }
                )
                if (nameFooter != null) {
                    Text(
                        text = nameFooter,
                        style = MaterialTheme.typography.bodySmall,
                        color = if (draft.isTooLong) palette.dangerText else palette.secondary
                    )
                }
            }
            if (draft.look != null) {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text(
                        text = stringResource(R.string.machines_edit_device_section),
                        style = MaterialTheme.typography.titleSmall,
                        fontWeight = FontWeight.SemiBold,
                        color = palette.foreground,
                        modifier = Modifier.semantics { heading() }
                    )
                    AidenMachineKindGrid(
                        selectedKind = previewLook.kind,
                        finish = previewLook.finish,
                        onSelect = { kind ->
                            if (draft.look != null) {
                                draft = draft.copy(look = draft.look?.copy(kind = kind))
                            }
                        }
                    )
                }
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text(
                        text = stringResource(R.string.machines_edit_finish_section),
                        style = MaterialTheme.typography.titleSmall,
                        fontWeight = FontWeight.SemiBold,
                        color = palette.foreground,
                        modifier = Modifier.semantics { heading() }
                    )
                    AidenMachineFinishGrid(
                        selectedFinish = previewLook.finish,
                        onSelect = { finish ->
                            if (draft.look != null) {
                                draft = draft.copy(look = draft.look?.copy(finish = finish))
                            }
                        }
                    )
                    Text(
                        text = stringResource(R.string.machines_edit_finish_footer),
                        style = MaterialTheme.typography.bodySmall,
                        color = palette.secondary
                    )
                }
            }
        }
    }
}

@Composable
private fun finishTextColor(finish: AidenMachineFinish, palette: AidenPalette): Color {
    val rgb = finish.tint(dark = palette.isDark)
    return Color(0xFF000000.toInt() or rgb)
}

@Composable
private fun AidenMachineKindGrid(
    selectedKind: AidenMachineKind,
    finish: AidenMachineFinish,
    onSelect: (AidenMachineKind) -> Unit
) {
    val palette = AidenTheme.palette
    val kinds = AidenMachineKind.entries
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        val spacing = 8.dp
        val columns = (maxWidth / 92.dp).toInt().coerceIn(2, 4)
        val rows = kinds.chunked(columns)
        Column(verticalArrangement = Arrangement.spacedBy(spacing)) {
            rows.forEach { rowKinds ->
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .selectableGroup(),
                    horizontalArrangement = Arrangement.spacedBy(spacing)
                ) {
                    rowKinds.forEach { kind ->
                        AidenMachineKindTile(
                            kind = kind,
                            finish = finish,
                            selected = kind == selectedKind,
                            onClick = { onSelect(kind) },
                            modifier = Modifier.weight(1f)
                        )
                    }
                    repeat(columns - rowKinds.size) {
                        Spacer(Modifier.weight(1f))
                    }
                }
            }
        }
    }
}

@Composable
private fun AidenMachineKindTile(
    kind: AidenMachineKind,
    finish: AidenMachineFinish,
    selected: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    val interaction = remember { MutableInteractionSource() }
    val title = stringResource(kind.titleRes)
    val tileFill by animateColorAsState(
        targetValue = if (selected) palette.accent.copy(alpha = 0.14f) else Color.Transparent,
        animationSpec = AidenMotion.nonSpatial(reduceMotion),
        label = "machine_kind_tile_fill"
    )
    val labelColor by animateColorAsState(
        targetValue = if (selected) palette.foreground else palette.secondary,
        animationSpec = AidenMotion.nonSpatial(reduceMotion),
        label = "machine_kind_tile_label"
    )
    val tileScale by animateFloatAsState(
        targetValue = if (selected && !reduceMotion) 1.03f else 1f,
        animationSpec = AidenMotion.snappy(reduceMotion),
        label = "machine_kind_tile_scale"
    )
    Surface(
        shape = RoundedCornerShape(12.dp),
        color = tileFill,
        modifier = modifier
            .heightIn(min = 84.dp)
            .graphicsLayer {
                scaleX = tileScale
                scaleY = tileScale
            }
            .tactilePress(interaction, targetScale = 0.96f)
            .selectable(
                selected = selected,
                role = Role.RadioButton,
                interactionSource = interaction,
                indication = null,
                onClick = onClick
            )
            .semantics { contentDescription = title }
    ) {
        Column(
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(4.dp),
            modifier = Modifier
                .clearAndSetSemantics { }
                .padding(horizontal = 4.dp, vertical = 10.dp)
        ) {
            AidenMachineArt(
                kind = kind,
                finish = finish,
                fill = 0.9f,
                modifier = Modifier.size(44.dp)
            )
            Text(
                text = title,
                style = MaterialTheme.typography.labelSmall,
                fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
                color = labelColor,
                textAlign = TextAlign.Center,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis
            )
        }
    }
}

@Composable
private fun AidenMachineFinishGrid(
    selectedFinish: AidenMachineFinish,
    onSelect: (AidenMachineFinish) -> Unit
) {
    val finishes = AidenMachineFinish.entries
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        val spacing = 8.dp
        val columns = (maxWidth / 68.dp).toInt().coerceIn(4, 6)
        val rows = finishes.chunked(columns)
        Column(verticalArrangement = Arrangement.spacedBy(spacing)) {
            rows.forEach { rowFinishes ->
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .selectableGroup(),
                    horizontalArrangement = Arrangement.spacedBy(spacing)
                ) {
                    rowFinishes.forEach { finish ->
                        AidenMachineFinishTile(
                            finish = finish,
                            selected = finish == selectedFinish,
                            onClick = { onSelect(finish) },
                            modifier = Modifier.weight(1f)
                        )
                    }
                    repeat(columns - rowFinishes.size) {
                        Spacer(Modifier.weight(1f))
                    }
                }
            }
        }
    }
}

@Composable
private fun AidenMachineFinishTile(
    finish: AidenMachineFinish,
    selected: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    val interaction = remember { MutableInteractionSource() }
    val tones = finish.tones
    val body = Color(0xFF000000.toInt() or tones.body)
    val accent = Color(0xFF000000.toInt() or tones.accent)
    val title = stringResource(finish.titleRes)
    val swatchScale by animateFloatAsState(
        targetValue = if (selected && !reduceMotion) 1.06f else 1f,
        animationSpec = AidenMotion.snappy(reduceMotion),
        label = "machine_finish_swatch_scale"
    )
    val labelColor by animateColorAsState(
        targetValue = if (selected) palette.foreground else palette.secondary,
        animationSpec = AidenMotion.nonSpatial(reduceMotion),
        label = "machine_finish_label_color"
    )
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(4.dp),
        modifier = modifier
            .heightIn(min = 72.dp)
            .tactilePress(interaction, targetScale = 0.95f)
            .selectable(
                selected = selected,
                role = Role.RadioButton,
                interactionSource = interaction,
                indication = null,
                onClick = onClick
            )
            .semantics { contentDescription = title }
    ) {
        Box(
            contentAlignment = Alignment.Center,
            modifier = Modifier
                .clearAndSetSemantics { }
                .size(44.dp)
                .graphicsLayer {
                    scaleX = swatchScale
                    scaleY = swatchScale
                }
                .clip(CircleShape)
                .background(body)
        ) {
            Box(
                contentAlignment = Alignment.Center,
                modifier = Modifier
                    .size(30.dp)
                    .clip(CircleShape)
                    .background(accent)
            ) {
                androidx.compose.animation.AnimatedVisibility(
                    visible = selected,
                    enter = if (reduceMotion) {
                        fadeIn(snap())
                    } else {
                        fadeIn(AidenMotion.short(false)) + scaleIn(AidenMotion.snappy(false), initialScale = 0.65f)
                    },
                    exit = if (reduceMotion) {
                        fadeOut(snap())
                    } else {
                        fadeOut(AidenMotion.short(false)) + scaleOut(AidenMotion.snappy(false), targetScale = 0.65f)
                    }
                ) {
                    Icon(
                        Icons.Filled.Check,
                        contentDescription = null,
                        tint = AidenPalette.readableOn(accent),
                        modifier = Modifier.size(18.dp)
                    )
                }
            }
        }
        Text(
            text = title,
            style = MaterialTheme.typography.labelSmall,
            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
            color = labelColor,
            textAlign = TextAlign.Center,
            maxLines = 2,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.clearAndSetSemantics { }
        )
    }
}
