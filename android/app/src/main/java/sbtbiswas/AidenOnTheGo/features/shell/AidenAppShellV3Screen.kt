package sbtbiswas.AidenOnTheGo.features.shell

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Menu
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.DrawerValue
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ModalNavigationDrawer
import androidx.compose.material3.Text
import androidx.compose.material3.rememberDrawerState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.features.bots.AidenRemoteBotDeleter
import sbtbiswas.AidenOnTheGo.features.remote.AidenConnectionState
import sbtbiswas.AidenOnTheGo.features.remote.AidenHostRegistry
import sbtbiswas.AidenOnTheGo.features.remote.AidenHostSummaryState
import sbtbiswas.AidenOnTheGo.features.remote.AidenRemoteCoordinator
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineFinish
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineKind
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenKeepAwakeAccess
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenRemoteClientKeepAwakeTransport
import sbtbiswas.AidenOnTheGo.models.AidenAppNavigationV3Snapshot
import sbtbiswas.AidenOnTheGo.models.AidenAppNavigationV3Store
import sbtbiswas.AidenOnTheGo.models.AidenAppTabV3
import sbtbiswas.AidenOnTheGo.models.AidenBotAttention
import sbtbiswas.AidenOnTheGo.models.AidenBotSessionState
import sbtbiswas.AidenOnTheGo.models.AidenBotSummary
import sbtbiswas.AidenOnTheGo.models.AidenChatRowState
import sbtbiswas.AidenOnTheGo.models.AidenChatSummary
import sbtbiswas.AidenOnTheGo.models.AidenDockRecentItem
import sbtbiswas.AidenOnTheGo.models.AidenDockRecents
import sbtbiswas.AidenOnTheGo.models.AidenDrawerMachines
import sbtbiswas.AidenOnTheGo.models.AidenHomeActiveRunItem
import sbtbiswas.AidenOnTheGo.models.AidenHomeBotEntry
import sbtbiswas.AidenOnTheGo.models.AidenHomeMachineSummary
import sbtbiswas.AidenOnTheGo.models.AidenInstallation
import sbtbiswas.AidenOnTheGo.models.AidenMachinePreferencesSnapshot
import sbtbiswas.AidenOnTheGo.models.AidenNoWorkspace
import sbtbiswas.AidenOnTheGo.models.AidenSearchBotEntry
import sbtbiswas.AidenOnTheGo.models.AidenSearchChatEntry
import sbtbiswas.AidenOnTheGo.models.AidenSearchIndexInput
import sbtbiswas.AidenOnTheGo.models.AidenSearchMachineEntry
import sbtbiswas.AidenOnTheGo.models.AidenSearchWorkspaceEntry
import sbtbiswas.AidenOnTheGo.models.AidenTurnStart
import sbtbiswas.AidenOnTheGo.models.AidenUnifiedInboxEntry
import sbtbiswas.AidenOnTheGo.models.AidenWorkspace
import sbtbiswas.AidenOnTheGo.models.AidenMachinePreferencesStore as AidenMachinePreferencesV3Store
import sbtbiswas.AidenOnTheGo.persistence.AidenInstallationStore
import sbtbiswas.AidenOnTheGo.persistence.AidenProductArea
import sbtbiswas.AidenOnTheGo.persistence.AidenProductNavigationStore
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability
import sbtbiswas.AidenOnTheGo.ui.theme.AidenAdaptiveLayoutClass
import sbtbiswas.AidenOnTheGo.ui.theme.AidenDialogConfirmButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenDialogDismissButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenNavigationRail
import sbtbiswas.AidenOnTheGo.ui.theme.AidenNavigationTab
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSegmentedPillRow
import sbtbiswas.AidenOnTheGo.ui.theme.AidenShape
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.currentAidenAdaptiveLayout
import java.time.Instant

/** The shell content chosen from the paired computers and the selected tab/sub-mode. */
internal sealed interface AidenShellV3Content {
    data object UnpairedHome : AidenShellV3Content
    data object Home : AidenShellV3Content
    data object Inbox : AidenShellV3Content
    data object AllChats : AidenShellV3Content
    data object Bots : AidenShellV3Content
    data object Workspaces : AidenShellV3Content
}

/** Normalized v3 shell destination: an Inbox tab is the Chats tab's Inbox sub-mode. */
internal data class AidenShellV3Destination(
    val tab: AidenAppTabV3,
    val chatsSegment: AidenChatsSegment
)

internal fun aidenShellV3Destination(
    tab: AidenAppTabV3,
    chatsSegment: AidenChatsSegment
): AidenShellV3Destination = when (tab) {
    AidenAppTabV3.INBOX -> AidenShellV3Destination(AidenAppTabV3.CHATS, AidenChatsSegment.INBOX)
    AidenAppTabV3.CHATS -> AidenShellV3Destination(AidenAppTabV3.CHATS, chatsSegment)
    AidenAppTabV3.BOTS,
    AidenAppTabV3.WORKSPACES -> AidenShellV3Destination(tab, chatsSegment)
}

internal fun aidenShellV3Content(
    installations: List<AidenInstallation>,
    destination: AidenShellV3Destination
): AidenShellV3Content {
    if (installations.isEmpty()) return AidenShellV3Content.UnpairedHome
    return when (destination.tab) {
        AidenAppTabV3.CHATS -> when (destination.chatsSegment) {
            AidenChatsSegment.HOME -> AidenShellV3Content.Home
            AidenChatsSegment.INBOX -> AidenShellV3Content.Inbox
            AidenChatsSegment.ALL -> AidenShellV3Content.AllChats
        }
        AidenAppTabV3.INBOX -> AidenShellV3Content.Inbox
        AidenAppTabV3.BOTS -> AidenShellV3Content.Bots
        AidenAppTabV3.WORKSPACES -> AidenShellV3Content.Workspaces
    }
}

/** Where opening an Inbox row or a recent conversation should navigate. */
internal sealed interface AidenShellConversationTarget {
    val instanceId: String
    val objectId: String

    data class Chat(override val instanceId: String, val chatId: String) : AidenShellConversationTarget {
        override val objectId: String get() = chatId
    }

    data class Bot(override val instanceId: String, val botId: String) : AidenShellConversationTarget {
        override val objectId: String get() = botId
    }
}

internal fun aidenShellInboxTarget(entry: AidenUnifiedInboxEntry): AidenShellConversationTarget =
    if (entry.isBot) {
        AidenShellConversationTarget.Bot(entry.instanceId, entry.id)
    } else {
        AidenShellConversationTarget.Chat(entry.instanceId, entry.id)
    }

/** Starts Catch Up or advances it to its next row; null when nothing (or nothing left) waits. */
internal fun aidenShellCatchUpEntry(
    store: AidenUnifiedInboxStore,
    advance: Boolean
): AidenUnifiedInboxEntry? = if (advance) store.advanceCatchUp() else store.startCatchUp()

/** Switches the active computer only when it differs; returns whether a switch happened. */
internal fun aidenShellSwitchActiveInstallation(
    store: AidenInstallationStore,
    instanceId: String
): Boolean {
    if (store.activeInstallationId.value == instanceId) return false
    store.setActiveInstallation(instanceId)
    return true
}

private const val RECENT_CHAT_PREFIX = "chat"
private const val RECENT_BOT_PREFIX = "bot"

internal fun aidenShellRecentItemForChat(
    instanceId: String,
    deviceId: String,
    machineName: String,
    chatId: String,
    title: String,
    workspaceName: String?
): AidenDockRecentItem = AidenDockRecentItem(
    id = "$RECENT_CHAT_PREFIX|$instanceId|$deviceId|$chatId",
    title = title.ifBlank { chatId },
    subtitle = workspaceName,
    isBot = false,
    instanceId = instanceId,
    machineName = machineName
)

internal fun aidenShellRecentItemForBot(
    instanceId: String,
    deviceId: String,
    machineName: String,
    botId: String,
    title: String
): AidenDockRecentItem = AidenDockRecentItem(
    id = "$RECENT_BOT_PREFIX|$instanceId|$deviceId|$botId",
    title = title.ifBlank { botId },
    subtitle = null,
    isBot = true,
    instanceId = instanceId,
    machineName = machineName
)

internal fun aidenShellRecentTarget(item: AidenDockRecentItem): AidenShellConversationTarget? {
    val parts = item.id.split('|', limit = 4)
    if (parts.size != 4) return null
    if (parts[1] != item.instanceId) return null
    return when (parts[0]) {
        RECENT_CHAT_PREFIX -> AidenShellConversationTarget.Chat(parts[1], parts[3])
        RECENT_BOT_PREFIX -> AidenShellConversationTarget.Bot(parts[1], parts[3])
        else -> null
    }
}

internal fun aidenShellMachineDisplayName(
    installation: AidenInstallation,
    preferences: AidenMachinePreferencesSnapshot
): String = preferences.saved(installation.instanceId)?.nameOverride?.trim()?.takeIf { it.isNotEmpty() }
    ?: installation.name.takeIf { it.isNotBlank() }
    ?: installation.instanceId

internal fun aidenShellMachineKind(
    installation: AidenInstallation,
    preferences: AidenMachinePreferencesSnapshot
): AidenMachineKind = preferences.saved(installation.instanceId)?.kind
    ?: AidenMachineKind.inferredFromDisplayName(aidenShellMachineDisplayName(installation, preferences))

internal fun aidenShellMachineFinish(
    installation: AidenInstallation,
    preferences: AidenMachinePreferencesSnapshot,
    index: Int
): AidenMachineFinish {
    preferences.saved(installation.instanceId)?.finish?.let { return it }
    val order = AidenMachineFinish.assignmentOrder
    return order[Math.floorMod(index, order.size)]
}

internal fun aidenShellMachineLabel(
    state: AidenHostSummaryState,
    preferences: AidenMachinePreferencesSnapshot,
    index: Int
): AidenMachineLabel = AidenMachineLabel(
    instanceId = state.instanceId,
    name = aidenShellMachineDisplayName(state.installation, preferences),
    kind = aidenShellMachineKind(state.installation, preferences),
    finish = aidenShellMachineFinish(state.installation, preferences, index)
)

internal fun aidenShellHostStatus(state: AidenHostSummaryState): AidenMachineStatus = when {
    state.isRevoked -> AidenMachineStatus.REVOKED
    else -> when (state.connectionState) {
        AidenConnectionState.CONNECTED -> AidenMachineStatus.ONLINE
        AidenConnectionState.CONNECTING -> AidenMachineStatus.CONNECTING
        AidenConnectionState.OFFLINE ->
            if (state.connectionIssue?.pairAgain == true) AidenMachineStatus.NEEDS_PAIRING
            else AidenMachineStatus.OFFLINE
        AidenConnectionState.NEEDS_PAIRING -> AidenMachineStatus.NEEDS_PAIRING
    }
}

/** Builds the cross-machine Search index from every paired computer's live snapshot. */
internal fun aidenShellSearchIndex(
    hostStates: List<AidenHostSummaryState>,
    preferences: AidenMachinePreferencesSnapshot
): AidenSearchIndexInput {
    val machines = ArrayList<AidenSearchMachineEntry>()
    val chats = ArrayList<AidenSearchChatEntry>()
    val bots = ArrayList<AidenSearchBotEntry>()
    val workspaces = ArrayList<AidenSearchWorkspaceEntry>()
    hostStates.forEach { state ->
        val name = aidenShellMachineDisplayName(state.installation, preferences)
        val online = state.isOnline
        machines += AidenSearchMachineEntry(
            instanceId = state.instanceId,
            name = name,
            isOnline = online,
            lastConnectedAt = state.installation.lastConnectedAt
        )
        val workspaceNames = state.workspaces.associate { it.id to AidenNoWorkspace.label(it) }
        state.chats.forEach { chat ->
            chats += AidenSearchChatEntry(
                id = chat.id,
                title = chat.title,
                instanceId = state.instanceId,
                machineName = name,
                workspaceName = workspaceNames[chat.workspaceId],
                updatedAt = chat.updatedAt,
                isOnline = online
            )
        }
        state.bots.forEach { bot ->
            bots += AidenSearchBotEntry(
                id = bot.id,
                name = bot.name,
                instanceId = state.instanceId,
                machineName = name,
                purpose = bot.purpose,
                updatedAt = bot.updatedAt,
                isOnline = online
            )
        }
        state.workspaces.forEach { workspace ->
            workspaces += AidenSearchWorkspaceEntry(
                id = workspace.id,
                name = AidenNoWorkspace.label(workspace),
                instanceId = state.instanceId,
                machineName = name,
                branchName = workspace.git?.branch ?: workspace.branchName,
                repositoryName = workspace.repositoryName,
                updatedAt = workspace.updatedAt,
                isOnline = online
            )
        }
    }
    return AidenSearchIndexInput(
        chats = chats,
        bots = bots,
        workspaces = workspaces,
        machines = machines
    )
}

/**
 * The iOS v3 unified shell for Android: the slide-out navigation drawer, the
 * adaptive bottom dock or navigation rail, Home, the Unified Inbox, the unified
 * Chats/Bots/Workspaces tabs across every paired computer, and the calm unpaired
 * Home state.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AidenAppShellV3Screen(
    coordinator: AidenRemoteCoordinator,
    installationStore: AidenInstallationStore,
    navigationStore: AidenProductNavigationStore,
    hostRegistry: AidenHostRegistry?,
    machinePreferencesStore: AidenMachinePreferencesV3Store?,
    unifiedInboxStore: AidenUnifiedInboxStore,
    navigationV3Store: AidenAppNavigationV3Store?,
    shellTab: AidenAppTabV3,
    onShellTabChange: (AidenAppTabV3) -> Unit,
    chatsSegment: AidenChatsSegment,
    onChatsSegmentChange: (AidenChatsSegment) -> Unit,
    onNavigateToChat: (String) -> Unit,
    onNavigateToBotProfile: (String) -> Unit,
    onNavigateToBotChat: (String) -> Unit,
    onNavigateToBotEditor: (String?) -> Unit,
    onNavigateToBotMemory: (String) -> Unit,
    onNavigateToWorkspace: (String) -> Unit,
    onNavigateToWorkspaceFiles: (String) -> Unit,
    onNavigateToWorkspaceGit: (String) -> Unit,
    onNavigateToWorkspaceArtifacts: (String) -> Unit,
    onOpenSettings: () -> Unit,
    onOpenMachines: () -> Unit,
    onOpenMachine: (String) -> Unit,
    onOpenSearch: () -> Unit,
    onOpenScheduledTasks: () -> Unit,
    onOpenUsage: (() -> Unit)?,
    onOpenAppearance: () -> Unit,
    onPairDesktop: () -> Unit,
    modifier: Modifier = Modifier
) {
    val resources = LocalResources.current
    val drawerState = rememberDrawerState(DrawerValue.Closed)
    val uiScope = rememberCoroutineScope()
    val adaptiveLayout = currentAidenAdaptiveLayout()
    val compact = adaptiveLayout.layoutClass == AidenAdaptiveLayoutClass.COMPACT
    val navigationBottom = WindowInsets.navigationBars.asPaddingValues().calculateBottomPadding()
    val dockClearance = if (compact) navigationBottom + 88.dp else 0.dp

    val installations by installationStore.installations.collectAsStateWithLifecycle()
    val activeInstallationId by installationStore.activeInstallationId.collectAsStateWithLifecycle()
    val fallbackHostStates = remember { MutableStateFlow<List<AidenHostSummaryState>>(emptyList()) }
    val fallbackPreferences = remember { MutableStateFlow(AidenMachinePreferencesSnapshot()) }
    val fallbackNavigation = remember { MutableStateFlow(AidenAppNavigationV3Snapshot()) }
    val registryStates by (hostRegistry?.hostStates ?: fallbackHostStates).collectAsStateWithLifecycle()
    val preferences by (machinePreferencesStore?.snapshot ?: fallbackPreferences).collectAsStateWithLifecycle()
    val inboxState by unifiedInboxStore.state.collectAsStateWithLifecycle()
    val navigationSnapshot by (navigationV3Store?.snapshot ?: fallbackNavigation).collectAsStateWithLifecycle()
    val archivedIdsByInstance by coordinator.archiveStore.workspaceIDsByInstance.collectAsStateWithLifecycle()

    LaunchedEffect(installations.map { it.instanceId }) {
        val store = machinePreferencesStore ?: return@LaunchedEffect
        installations.forEach { installation -> store.preferences(installation.instanceId) }
    }

    val activeHostState = registryStates.firstOrNull { it.instanceId == activeInstallationId }
    val activeInstallation = installations.firstOrNull { it.id == activeInstallationId }
    val activeConnection = hostRegistry?.connection(activeInstallationId.orEmpty())
    val activeKeepAwakeController = remember(activeInstallationId) { coordinator.keepAwakeController() }
    val activeKeepAwakeState by activeKeepAwakeController.state.collectAsStateWithLifecycle()
    val activeKeepAwakeTransport = remember(
        activeConnection?.client,
        activeHostState?.isOnline,
        activeHostState?.server,
        activeInstallation?.id
    ) {
        val client = activeConnection?.client
        val canReadSchedules = activeInstallation?.hasNegotiatedAccess(AidenRemoteCapability.SCHEDULE_READ) == true
        if (client != null && activeHostState?.isOnline == true &&
            AidenKeepAwakeAccess.canAsk(activeHostState.server?.host, true, canReadSchedules)
        ) {
            AidenRemoteClientKeepAwakeTransport(client)
        } else {
            null
        }
    }
    LaunchedEffect(activeInstallationId, activeKeepAwakeTransport) {
        val id = activeInstallationId ?: return@LaunchedEffect
        activeKeepAwakeController.load(
            computerId = id,
            deviceId = activeInstallation?.deviceId,
            transport = activeKeepAwakeTransport
        )
    }
    val keepAwakeIds = remember(activeInstallationId, activeKeepAwakeState.isHoldingAwake) {
        val id = activeInstallationId
        if (id != null && activeKeepAwakeState.isHoldingAwake) setOf(id) else emptySet()
    }

    val drawerMachines = remember(installations, registryStates, preferences, keepAwakeIds) {
        AidenDrawerMachines.build(
            installations = installations,
            onlineInstanceIds = registryStates.filter { it.isOnline }.mapTo(mutableSetOf()) { it.instanceId },
            revokedInstanceIds = registryStates.filter { it.isRevoked }.mapTo(mutableSetOf()) { it.instanceId },
            keepAwakeInstanceIds = keepAwakeIds,
            activeRunsByInstance = registryStates.associate { it.instanceId to it.activeRunCount },
            needsYouByInstance = registryStates.associate { it.instanceId to it.needsYouCount },
            machineKinds = preferences.machines.mapValues { it.value.kind },
            machineFinishes = preferences.machines.mapValues { it.value.finish }
        )
    }

    val machineSummaries = remember(registryStates, preferences, keepAwakeIds) {
        registryStates.mapIndexed { index, state ->
            val installation = state.installation
            AidenHomeMachineSummary(
                instanceId = state.instanceId,
                name = aidenShellMachineDisplayName(installation, preferences),
                isOnline = state.isOnline,
                isRevoked = state.isRevoked,
                keepAwakeActive = state.instanceId in keepAwakeIds,
                activeRuns = state.activeRunCount,
                machineKind = aidenShellMachineKind(installation, preferences),
                machineFinish = aidenShellMachineFinish(installation, preferences, index)
            )
        }
    }

    val workingLabel = stringResource(R.string.home_status_working)
    val activeRunItems = remember(registryStates, preferences, workingLabel) {
        registryStates.flatMap { state ->
            val machineName = aidenShellMachineDisplayName(state.installation, preferences)
            val chatRuns = state.chats
                .filter { it.displayRowState == AidenChatRowState.WORKING }
                .map { chat ->
                    AidenHomeActiveRunItem(
                        instanceId = state.instanceId,
                        machineName = machineName,
                        chatId = chat.id,
                        title = chat.title.ifBlank { machineName },
                        statusText = workingLabel,
                        isBot = false
                    )
                }
            val botRuns = state.bots
                .filter { it.sessionState == AidenBotSessionState.RUNNING && !AidenBotAttention.needsYou(it) }
                .map { bot ->
                    AidenHomeActiveRunItem(
                        instanceId = state.instanceId,
                        machineName = machineName,
                        chatId = bot.id,
                        title = bot.name.ifBlank { machineName },
                        statusText = workingLabel,
                        isBot = true,
                        botId = bot.id
                    )
                }
            chatRuns + botRuns
        }
    }
    val connectedRunItems = remember(activeRunItems, machineSummaries) {
        aidenConnectedActiveRuns(activeRunItems, machineSummaries)
    }

    var now by remember { mutableStateOf(Instant.now()) }
    LaunchedEffect(Unit) {
        while (true) {
            delay(30_000)
            now = Instant.now()
        }
    }

    val destination = aidenShellV3Destination(shellTab, chatsSegment)
    val content = aidenShellV3Content(installations, destination)
    val selectedDrawerTab = if (destination.tab == AidenAppTabV3.CHATS &&
        destination.chatsSegment == AidenChatsSegment.INBOX
    ) {
        AidenAppTabV3.INBOX
    } else {
        destination.tab
    }
    val selectedRailTab = when {
        destination.tab == AidenAppTabV3.CHATS && destination.chatsSegment == AidenChatsSegment.INBOX ->
            AidenNavigationTab.INBOX
        destination.tab == AidenAppTabV3.CHATS -> AidenNavigationTab.CHATS
        destination.tab == AidenAppTabV3.BOTS -> AidenNavigationTab.BOTS
        else -> AidenNavigationTab.WORKSPACES
    }

    val machineNameFor: (String) -> String = { instanceId ->
        val state = registryStates.firstOrNull { it.instanceId == instanceId }
        val installation = state?.installation ?: installations.firstOrNull { it.id == instanceId }
        if (installation != null) aidenShellMachineDisplayName(installation, preferences) else instanceId
    }
    val deviceIdFor: (String) -> String = { instanceId ->
        registryStates.firstOrNull { it.instanceId == instanceId }?.installation?.deviceId
            ?: installations.firstOrNull { it.id == instanceId }?.deviceId
            ?: ""
    }

    val derivedRecents = remember(registryStates, preferences) {
        val items = ArrayList<Pair<Instant, AidenDockRecentItem>>()
        registryStates.forEach { state ->
            val machineName = aidenShellMachineDisplayName(state.installation, preferences)
            val deviceId = state.installation.deviceId
            val workspaceNames = state.workspaces.associate { it.id to AidenNoWorkspace.label(it) }
            state.chats.forEach { chat ->
                items += chat.updatedAt to aidenShellRecentItemForChat(
                    instanceId = state.instanceId,
                    deviceId = deviceId,
                    machineName = machineName,
                    chatId = chat.id,
                    title = chat.title,
                    workspaceName = workspaceNames[chat.workspaceId]
                )
            }
            state.bots.forEach { bot ->
                items += bot.updatedAt to aidenShellRecentItemForBot(
                    instanceId = state.instanceId,
                    deviceId = deviceId,
                    machineName = machineName,
                    botId = bot.id,
                    title = bot.name
                )
            }
        }
        items.sortedByDescending { it.first }.map { it.second }
    }
    val recents = remember(derivedRecents, navigationSnapshot.recentDestinations) {
        AidenDockRecents.merge(
            derivedRecents + navigationSnapshot.recentDestinations,
            AidenDockRecents.DRAWER_LIMIT
        )
    }

    val chatHosts = remember(registryStates, preferences, archivedIdsByInstance) {
        registryStates.mapIndexed { index, state ->
            val label = aidenShellMachineLabel(state, preferences, index)
            val archived = archivedIdsByInstance[state.instanceId].orEmpty()
            AidenUnifiedChatHost(
                label = label,
                deviceId = state.installation.deviceId,
                status = aidenShellHostStatus(state),
                chats = state.chats.filterNot { chat -> chat.workspaceId in archived },
                workspaceNames = state.workspaces.associate { it.id to AidenNoWorkspace.label(it) },
                isHiddenFromInbox = preferences.saved(state.instanceId)?.isHidden == true,
                isBlocked = false,
                supportsReadState = state.serverInfo?.supportsChatReadState == true,
                supportsTriage = state.serverInfo?.supportsChatTriage == true &&
                    state.installation.hasNegotiatedAccess(AidenRemoteCapability.CHAT_WRITE),
                botNeedsYouCount = state.bots.count { AidenBotAttention.needsYou(it) }
            )
        }
    }
    val botMachines = remember(registryStates, preferences) {
        registryStates.mapIndexed { index, state ->
            AidenUnifiedBotMachine(
                label = aidenShellMachineLabel(state, preferences, index),
                deviceId = state.installation.deviceId,
                status = aidenShellHostStatus(state),
                availability = AidenBotsAvailability.resolve(state.installation),
                bots = state.bots,
                conversations = emptyList()
            )
        }
    }
    val workspaceMachines = remember(registryStates, preferences, archivedIdsByInstance) {
        registryStates.mapIndexed { index, state ->
            AidenUnifiedWorkspacesMachine(
                label = aidenShellMachineLabel(state, preferences, index),
                deviceId = state.installation.deviceId,
                status = aidenShellHostStatus(state),
                workspaces = state.workspaces,
                chats = state.chats,
                archivedWorkspaceIds = archivedIdsByInstance[state.instanceId].orEmpty(),
                extras = emptyMap()
            )
        }
    }

    val fallbackMachineId = installationStore.activeInstallationId.value
        ?: registryStates.firstOrNull { it.isOnline }?.instanceId
        ?: installations.firstOrNull()?.id
    var selectedMachineId by rememberSaveable {
        mutableStateOf(machinePreferencesStore?.defaultRunOnInstanceId())
    }
    val effectiveSelectedMachineId = selectedMachineId
        ?.takeIf { id -> machineSummaries.any { it.instanceId == id && !it.isRevoked } }
        ?: machinePreferencesStore?.defaultRunOnInstanceId()
        ?.takeIf { id -> machineSummaries.any { it.instanceId == id && !it.isRevoked } }

    var composerText by rememberSaveable { mutableStateOf("") }
    var composerNotice by remember { mutableStateOf<String?>(null) }
    var isSending by remember { mutableStateOf(false) }
    var pendingBotDelete by remember { mutableStateOf<Pair<AidenHostObjectId, AidenBotSummary>?>(null) }
    var deletingBot by remember { mutableStateOf(false) }

    fun openDrawer() {
        uiScope.launch { drawerState.open() }
    }

    fun closeDrawer() {
        uiScope.launch { drawerState.close() }
    }

    fun selectTab(tab: AidenAppTabV3) {
        closeDrawer()
        when (tab) {
            AidenAppTabV3.INBOX -> {
                onChatsSegmentChange(AidenChatsSegment.INBOX)
                onShellTabChange(AidenAppTabV3.INBOX)
            }
            AidenAppTabV3.CHATS -> {
                if (chatsSegment == AidenChatsSegment.INBOX) onChatsSegmentChange(AidenChatsSegment.HOME)
                onShellTabChange(AidenAppTabV3.CHATS)
            }
            else -> onShellTabChange(tab)
        }
    }

    fun openConversationTarget(
        target: AidenShellConversationTarget,
        recent: AidenDockRecentItem? = null
    ) {
        aidenShellSwitchActiveInstallation(installationStore, target.instanceId)
        if (recent != null) {
            uiScope.launch { navigationV3Store?.recordRecentDestination(recent) }
        }
        when (target) {
            is AidenShellConversationTarget.Chat -> onNavigateToChat(target.chatId)
            is AidenShellConversationTarget.Bot -> onNavigateToBotChat(target.botId)
        }
    }

    fun openInboxEntry(entry: AidenUnifiedInboxEntry) {
        val recent = if (entry.isBot) {
            aidenShellRecentItemForBot(
                instanceId = entry.instanceId,
                deviceId = entry.deviceId,
                machineName = entry.machineName,
                botId = entry.id,
                title = entry.title
            )
        } else {
            aidenShellRecentItemForChat(
                instanceId = entry.instanceId,
                deviceId = entry.deviceId,
                machineName = entry.machineName,
                chatId = entry.id,
                title = entry.title,
                workspaceName = entry.workspaceName
            )
        }
        openConversationTarget(aidenShellInboxTarget(entry), recent)
    }

    fun startCatchUpAndOpen() {
        val first = aidenShellCatchUpEntry(unifiedInboxStore, advance = false)
        if (first == null) {
            onChatsSegmentChange(AidenChatsSegment.INBOX)
            onShellTabChange(AidenAppTabV3.INBOX)
            return
        }
        onChatsSegmentChange(AidenChatsSegment.INBOX)
        openInboxEntry(first)
    }

    fun openActiveRun(run: AidenHomeActiveRunItem) {
        val recent = if (run.isBot && run.botId != null) {
            aidenShellRecentItemForBot(
                instanceId = run.instanceId,
                deviceId = deviceIdFor(run.instanceId),
                machineName = run.machineName,
                botId = run.botId,
                title = run.title
            )
        } else {
            aidenShellRecentItemForChat(
                instanceId = run.instanceId,
                deviceId = deviceIdFor(run.instanceId),
                machineName = run.machineName,
                chatId = run.chatId,
                title = run.title,
                workspaceName = null
            )
        }
        val target = if (run.isBot && run.botId != null) {
            AidenShellConversationTarget.Bot(run.instanceId, run.botId)
        } else {
            AidenShellConversationTarget.Chat(run.instanceId, run.chatId)
        }
        openConversationTarget(target, recent)
    }

    fun startChat(
        prompt: String?,
        targetInstanceId: String? = null,
        explicitWorkspaceId: String? = null
    ) {
        val text = prompt?.trim().orEmpty()
        val instanceId = targetInstanceId
            ?: installationStore.activeInstallationId.value
            ?: registryStates.firstOrNull { it.isOnline }?.instanceId
            ?: installations.firstOrNull()?.id
        if (instanceId == null) {
            onPairDesktop()
            return
        }
        val host = registryStates.firstOrNull { it.instanceId == instanceId }
        val name = machineNameFor(instanceId)
        val client = hostRegistry?.connection(instanceId)?.client
            ?: coordinator.client.value?.takeIf { coordinator.activeInstanceId == instanceId }
        if (client == null) {
            val message = resources.getString(R.string.shell_v3_error_computer_unavailable, name)
            if (prompt != null) composerNotice = message else coordinator.presentError(message)
            return
        }
        val workspaces: List<AidenWorkspace> = host?.workspaces.orEmpty()
        val archived = archivedIdsByInstance[instanceId].orEmpty()
        val selectedWorkspaceId = explicitWorkspaceId ?: navigationStore.selectedWorkspaceId(instanceId)
        val workspace = workspaces.firstOrNull { it.id == selectedWorkspaceId && it.id !in archived }
            ?: AidenNoWorkspace.home(workspaces)?.takeIf { it.id !in archived }
            ?: AidenNoWorkspace.unarchived(workspaces, archived).firstOrNull()
        if (workspace == null) {
            val message = resources.getString(R.string.shell_v3_error_no_workspace, name)
            if (prompt != null) composerNotice = message else coordinator.presentError(message)
            return
        }
        val showSending = prompt != null
        if (showSending) {
            isSending = true
            composerNotice = resources.getString(R.string.home_composer_starting_on, name)
        }
        uiScope.launch {
            try {
                val chat = client.createChat(workspace.id, noWorkspace = workspace.noWorkspace)
                if (text.isNotEmpty()) {
                    client.startTurn(chat.id, AidenTurnStart(text = text))
                }
                aidenShellSwitchActiveInstallation(installationStore, instanceId)
                navigationStore.setSelectedWorkspaceId(instanceId, chat.workspaceId)
                navigationStore.setSelectedArea(instanceId, AidenProductArea.WORKSPACES)
                hostRegistry?.refresh(instanceId)
                composerText = ""
                composerNotice = null
                onNavigateToChat(chat.id)
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (error: Exception) {
                val message = error.message?.takeIf { it.isNotBlank() }
                    ?: resources.getString(R.string.shell_v3_error_create_chat, name)
                if (showSending) composerNotice = message else coordinator.presentError(message)
            } finally {
                if (showSending) isSending = false
            }
        }
    }

    fun openBotEditorOnActiveComputer() {
        val target = fallbackMachineId
        if (target != null) aidenShellSwitchActiveInstallation(installationStore, target)
        onNavigateToBotEditor(null)
    }

    val waitingChats = remember(registryStates) {
        registryStates.sumOf { state ->
            state.chats.count { chat ->
                chat.displayRowState == AidenChatRowState.NEEDS_APPROVAL ||
                    chat.displayRowState == AidenChatRowState.NEEDS_INPUT
            }
        }
    }
    val hiddenMachineIds = remember(preferences) {
        preferences.machines.filterValues { it.isHidden }.keys
    }
    val homeBots = remember(registryStates, preferences) {
        registryStates.flatMap { state ->
            val machineName = aidenShellMachineDisplayName(state.installation, preferences)
            state.bots.map { bot -> AidenHomeBotEntry(state.instanceId, bot, machineName) }
        }
    }
    val homeState = AidenHomeScreenState(
        machines = machineSummaries,
        bots = homeBots,
        feed = emptyList(),
        activeRuns = activeRunItems,
        selectedMachineId = effectiveSelectedMachineId,
        now = now,
        waitingChats = waitingChats,
        inboxNeedsYouCount = inboxState.needsYouCount,
        composerText = composerText,
        composerNotice = composerNotice,
        isSending = isSending,
        hiddenMachineIds = hiddenMachineIds
    )
    val homeActions = AidenHomeActions(
        onOpenDrawer = ::openDrawer,
        onOpenSettings = onOpenSettings,
        onOpenSearch = onOpenSearch,
        onOpenInbox = {
            onChatsSegmentChange(AidenChatsSegment.INBOX)
            onShellTabChange(AidenAppTabV3.INBOX)
        },
        onAddComputer = onPairDesktop,
        onManageComputers = onOpenMachines,
        onSelectMachine = { id ->
            selectedMachineId = id
            machinePreferencesStore?.setDefaultRunOn(id)
        },
        onOpenBot = { item ->
            val recent = aidenShellRecentItemForBot(
                instanceId = item.instanceId,
                deviceId = deviceIdFor(item.instanceId),
                machineName = item.machineName,
                botId = item.botId,
                title = item.botName
            )
            openConversationTarget(AidenShellConversationTarget.Bot(item.instanceId, item.botId), recent)
        },
        onOpenBotSprite = { entry ->
            val recent = aidenShellRecentItemForBot(
                instanceId = entry.instanceId,
                deviceId = deviceIdFor(entry.instanceId),
                machineName = entry.machineName,
                botId = entry.bot.id,
                title = entry.bot.name
            )
            openConversationTarget(AidenShellConversationTarget.Bot(entry.instanceId, entry.bot.id), recent)
        },
        onSeeAllBots = { selectTab(AidenAppTabV3.BOTS) },
        onCatchUp = { startCatchUpAndOpen() },
        onOpenBots = { selectTab(AidenAppTabV3.BOTS) },
        onComposerTextChange = { value ->
            composerText = value
            composerNotice = null
        },
        onSend = { text, machineId ->
            if (text.isNotBlank()) startChat(prompt = text, targetInstanceId = machineId)
        },
        onOpenActiveRun = { run -> openActiveRun(run) }
    )

    fun openRecent(item: AidenDockRecentItem) {
        aidenShellRecentTarget(item)?.let { target -> openConversationTarget(target) }
    }

    ModalNavigationDrawer(
        drawerState = drawerState,
        gesturesEnabled = true,
        modifier = modifier.fillMaxSize(),
        drawerContent = {
            AidenDrawerSheet(
                selectedTab = selectedDrawerTab,
                needsYouCount = inboxState.needsYouCount,
                machines = drawerMachines,
                onSelectTab = { tab -> selectTab(tab) },
                onSearch = {
                    closeDrawer()
                    onOpenSearch()
                },
                onOpenScheduled = {
                    closeDrawer()
                    onOpenScheduledTasks()
                },
                onOpenUsage = {
                    closeDrawer()
                    onOpenUsage?.invoke()
                },
                onOpenMachine = { machine ->
                    closeDrawer()
                    aidenShellSwitchActiveInstallation(installationStore, machine.instanceId)
                    onOpenMachine(machine.instanceId)
                },
                onAddComputer = {
                    closeDrawer()
                    onPairDesktop()
                },
                onManageComputers = {
                    closeDrawer()
                    onOpenMachines()
                },
                onOpenSettings = {
                    closeDrawer()
                    onOpenSettings()
                },
                onOpenAppearance = {
                    closeDrawer()
                    onOpenAppearance()
                },
                usageEnabled = onOpenUsage != null
            )
        }
    ) {
        Row(Modifier.fillMaxSize()) {
            if (adaptiveLayout.usesNavigationRail) {
                AidenNavigationRail(
                    selectedTab = selectedRailTab,
                    onSelectTab = { tab ->
                        when (tab) {
                            AidenNavigationTab.CHATS -> selectTab(AidenAppTabV3.CHATS)
                            AidenNavigationTab.INBOX -> selectTab(AidenAppTabV3.INBOX)
                            AidenNavigationTab.BOTS -> selectTab(AidenAppTabV3.BOTS)
                            AidenNavigationTab.WORKSPACES -> selectTab(AidenAppTabV3.WORKSPACES)
                        }
                    },
                    onSearch = onOpenSearch,
                    onSettings = onOpenSettings,
                    onMachines = onOpenMachines,
                    adaptiveLayout = adaptiveLayout
                )
            }
            Box(Modifier.weight(1f).fillMaxSize()) {
                Column(Modifier.fillMaxSize().padding(bottom = dockClearance)) {
                    when (content) {
                        AidenShellV3Content.UnpairedHome -> {
                            AidenHomeScreen(
                                state = AidenHomeScreenState(now = now),
                                actions = AidenHomeActions(
                                    onOpenDrawer = ::openDrawer,
                                    onOpenSettings = onOpenSettings,
                                    onAddComputer = onPairDesktop
                                ),
                                modifier = Modifier.fillMaxSize()
                            )
                        }
                        AidenShellV3Content.Home -> {
                            AidenShellV3ChatsHeader(
                                selectedSegment = destination.chatsSegment,
                                onSelectSegment = onChatsSegmentChange,
                                onOpenDrawer = ::openDrawer
                            )
                            AidenHomeScreen(
                                state = homeState,
                                actions = homeActions,
                                coordinator = coordinator,
                                modifier = Modifier.fillMaxSize().weight(1f)
                            )
                        }
                        AidenShellV3Content.Inbox -> {
                            AidenShellV3ChatsHeader(
                                selectedSegment = destination.chatsSegment,
                                onSelectSegment = onChatsSegmentChange,
                                onOpenDrawer = ::openDrawer
                            )
                            AidenInboxTabScreen(
                                store = unifiedInboxStore,
                                onOpenEntry = { entry -> openInboxEntry(entry) },
                                modifier = Modifier.fillMaxWidth().weight(1f),
                                onOpenMachines = onOpenMachines,
                                onAddComputer = onPairDesktop,
                                onCatchUp = { startCatchUpAndOpen() }
                            )
                        }
                        AidenShellV3Content.AllChats -> {
                            AidenShellV3ChatsHeader(
                                selectedSegment = destination.chatsSegment,
                                onSelectSegment = onChatsSegmentChange,
                                onOpenDrawer = ::openDrawer
                            )
                            key(destination.chatsSegment) {
                                AidenChatsTabScreen(
                                    hosts = chatHosts,
                                    onOpenChat = { hostId, summary ->
                                        val workspaceName = registryStates
                                            .firstOrNull { it.instanceId == hostId.instanceId }
                                            ?.workspaces
                                            ?.firstOrNull { it.id == summary.workspaceId }
                                            ?.let { AidenNoWorkspace.label(it) }
                                        val recent = aidenShellRecentItemForChat(
                                            instanceId = hostId.instanceId,
                                            deviceId = hostId.deviceId,
                                            machineName = machineNameFor(hostId.instanceId),
                                            chatId = summary.id,
                                            title = summary.title,
                                            workspaceName = workspaceName
                                        )
                                        openConversationTarget(
                                            AidenShellConversationTarget.Chat(hostId.instanceId, summary.id),
                                            recent
                                        )
                                    },
                                    onNewChat = { startChat(prompt = null) },
                                    onAddComputer = onPairDesktop,
                                    modifier = Modifier.fillMaxWidth().weight(1f),
                                    onRefresh = { hostRegistry?.refreshAll() },
                                    initialSegment = AidenChatsSegment.ALL,
                                    onRenameChat = { hostId, summary, title ->
                                        val client = hostRegistry?.connection(hostId.instanceId)?.client
                                        if (client == null) {
                                            coordinator.presentError(resources.getString(R.string.shell_v3_rename_failed))
                                        } else {
                                            try {
                                                client.renameChat(summary.id, summary.revision, title)
                                                hostRegistry.refresh(hostId.instanceId)
                                            } catch (cancelled: CancellationException) {
                                                throw cancelled
                                            } catch (_: Exception) {
                                                coordinator.presentError(resources.getString(R.string.shell_v3_rename_failed))
                                            }
                                        }
                                    },
                                    onArchiveChat = { hostId, summary ->
                                        coordinator.archiveStore.archive(summary.workspaceId, hostId.instanceId)
                                    }
                                )
                            }
                        }
                        AidenShellV3Content.Bots -> {
                            AidenShellV3MenuTopBar(onOpenDrawer = ::openDrawer)
                            AidenBotsTabScreen(
                                machines = botMachines,
                                onOpenBot = { hostId, bot ->
                                    val recent = aidenShellRecentItemForBot(
                                        instanceId = hostId.instanceId,
                                        deviceId = hostId.deviceId,
                                        machineName = machineNameFor(hostId.instanceId),
                                        botId = bot.id,
                                        title = bot.name
                                    )
                                    openConversationTarget(
                                        AidenShellConversationTarget.Bot(hostId.instanceId, bot.id),
                                        recent
                                    )
                                },
                                onOpenBotProfile = { hostId, bot ->
                                    aidenShellSwitchActiveInstallation(installationStore, hostId.instanceId)
                                    onNavigateToBotProfile(bot.id)
                                },
                                onNewBot = { openBotEditorOnActiveComputer() },
                                onAddComputer = onPairDesktop,
                                modifier = Modifier.fillMaxWidth().weight(1f),
                                onOpenBotMemory = { hostId, bot ->
                                    aidenShellSwitchActiveInstallation(installationStore, hostId.instanceId)
                                    onNavigateToBotMemory(bot.id)
                                },
                                onOpenBotAdvanced = { hostId, bot ->
                                    aidenShellSwitchActiveInstallation(installationStore, hostId.instanceId)
                                    onNavigateToBotProfile(bot.id)
                                },
                                onDeleteBot = { hostId, bot ->
                                    pendingBotDelete = hostId to bot
                                },
                                onRefresh = { hostRegistry?.refreshAll() }
                            )
                        }
                        AidenShellV3Content.Workspaces -> {
                            AidenShellV3MenuTopBar(onOpenDrawer = ::openDrawer)
                            AidenWorkspacesTabScreen(
                                machines = workspaceMachines,
                                onOpenWorkspace = { hostId, workspace ->
                                    aidenShellSwitchActiveInstallation(installationStore, hostId.instanceId)
                                    navigationStore.setSelectedWorkspaceId(hostId.instanceId, workspace.id)
                                    onNavigateToWorkspace(workspace.id)
                                },
                                onOpenFiles = { hostId, workspace ->
                                    aidenShellSwitchActiveInstallation(installationStore, hostId.instanceId)
                                    onNavigateToWorkspaceFiles(workspace.id)
                                },
                                onOpenGit = { hostId, workspace ->
                                    aidenShellSwitchActiveInstallation(installationStore, hostId.instanceId)
                                    onNavigateToWorkspaceGit(workspace.id)
                                },
                                onOpenArtifacts = { hostId, workspace ->
                                    aidenShellSwitchActiveInstallation(installationStore, hostId.instanceId)
                                    onNavigateToWorkspaceArtifacts(workspace.id)
                                },
                                onNewChat = { startChat(prompt = null) },
                                onNewWorktree = {
                                    coordinator.presentError(
                                        resources.getString(R.string.shell_v3_worktree_unavailable)
                                    )
                                },
                                onAddComputer = onPairDesktop,
                                modifier = Modifier.fillMaxWidth().weight(1f),
                                onRefresh = { hostRegistry?.refreshAll() }
                            )
                        }
                    }
                }

                if (compact) {
                    if (content != AidenShellV3Content.Home &&
                        content != AidenShellV3Content.UnpairedHome &&
                        connectedRunItems.isNotEmpty()
                    ) {
                        AidenRunningAccessory(
                            runs = connectedRunItems,
                            onOpenRun = { run -> openActiveRun(run) },
                            modifier = Modifier
                                .align(Alignment.BottomCenter)
                                .padding(bottom = dockClearance + 4.dp)
                        )
                    }
                    AidenDock(
                        selection = selectedDrawerTab,
                        needsYouCount = inboxState.needsYouCount,
                        onSelect = { tab -> selectTab(tab) },
                        recents = recents,
                        onOpenRecent = { item -> openRecent(item) },
                        onSearchClick = onOpenSearch,
                        onNewChatFooter = { startChat(prompt = null) },
                        modifier = Modifier.align(Alignment.BottomCenter)
                    )
                }
            }
        }
    }

    pendingBotDelete?.let { (hostId, bot) ->
        AlertDialog(
            onDismissRequest = { if (!deletingBot) pendingBotDelete = null },
            title = { Text(stringResource(R.string.shell_v3_delete_bot_title, bot.name)) },
            text = { Text(stringResource(R.string.shell_v3_delete_bot_body, bot.name)) },
            confirmButton = {
                AidenDialogConfirmButton(
                    text = stringResource(R.string.shell_v3_delete_bot_confirm),
                    destructive = true,
                    enabled = !deletingBot,
                    onClick = {
                        deletingBot = true
                        uiScope.launch {
                            try {
                                val client = hostRegistry?.connection(hostId.instanceId)?.client
                                if (client == null) {
                                    coordinator.presentError(resources.getString(R.string.bot_delete_connect))
                                } else {
                                    AidenRemoteBotDeleter.delete(client, bot.id)
                                    hostRegistry.refresh(hostId.instanceId)
                                }
                            } catch (cancelled: CancellationException) {
                                throw cancelled
                            } catch (_: Exception) {
                                coordinator.presentError(resources.getString(R.string.bot_delete_failed))
                            } finally {
                                deletingBot = false
                                pendingBotDelete = null
                            }
                        }
                    }
                )
            },
            dismissButton = {
                AidenDialogDismissButton(
                    text = stringResource(R.string.action_cancel),
                    onClick = { if (!deletingBot) pendingBotDelete = null }
                )
            },
            shape = AidenShape.Dialog,
            containerColor = AidenTheme.palette.raised
        )
    }
}

@Composable
private fun AidenShellV3MenuTopBar(onOpenDrawer: () -> Unit) {
    Row(
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier
            .fillMaxWidth()
            .statusBarsPadding()
            .padding(horizontal = 12.dp, vertical = 4.dp)
    ) {
        AidenShellRoundIconButton(
            icon = Icons.Default.Menu,
            contentDescription = stringResource(R.string.shell_v3_open_menu),
            onClick = onOpenDrawer
        )
    }
}

@Composable
private fun AidenShellV3ChatsHeader(
    selectedSegment: AidenChatsSegment,
    onSelectSegment: (AidenChatsSegment) -> Unit,
    onOpenDrawer: () -> Unit
) {
    val resources = LocalResources.current
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .statusBarsPadding()
            .padding(horizontal = 16.dp, vertical = 6.dp)
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier.fillMaxWidth()
        ) {
            AidenShellRoundIconButton(
                icon = Icons.Default.Menu,
                contentDescription = stringResource(R.string.shell_v3_open_menu),
                onClick = onOpenDrawer
            )
        }
        AidenSegmentedPillRow(
            options = AidenChatsSegment.entries,
            selected = selectedSegment,
            onSelect = onSelectSegment,
            label = { segment -> resources.getString(segment.titleRes) },
            modifier = Modifier.padding(top = 8.dp)
        )
    }
}
