package sbtbiswas.AidenOnTheGo.features.shell

import android.content.Context
import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.ContentTransform
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.isImeVisible
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.union
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Menu
import androidx.compose.material.icons.outlined.Add
import androidx.compose.material.icons.outlined.Edit
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.ripple
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.core.content.edit
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.features.bots.AidenRemoteBotDeleter
import sbtbiswas.AidenOnTheGo.features.livevoice.aidenCanOfferLiveVoice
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
import sbtbiswas.AidenOnTheGo.models.AidenDockRecentItem
import sbtbiswas.AidenOnTheGo.models.AidenDockRecents
import sbtbiswas.AidenOnTheGo.models.AidenDrawerMachines
import sbtbiswas.AidenOnTheGo.models.AidenHomeActiveRunItem
import sbtbiswas.AidenOnTheGo.models.AidenHomeBotEntry
import sbtbiswas.AidenOnTheGo.models.AidenHomeFeedEntry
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
import sbtbiswas.AidenOnTheGo.ui.theme.AidenMotion
import sbtbiswas.AidenOnTheGo.ui.theme.AidenNavigationRail
import sbtbiswas.AidenOnTheGo.ui.theme.AidenNavigationTab
import sbtbiswas.AidenOnTheGo.ui.theme.AidenShape
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenUi
import sbtbiswas.AidenOnTheGo.ui.theme.LocalAidenHaptics
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import sbtbiswas.AidenOnTheGo.ui.theme.currentAidenAdaptiveLayout
import sbtbiswas.AidenOnTheGo.ui.theme.tactilePress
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

/** Top-level tab groups that each own their own header so crossfades never stack two headers. */
private enum class AidenShellV3DeckGroup {
    UNPAIRED_HOME,
    CHATS,
    BOTS,
    WORKSPACES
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
    if (installations.isEmpty()) {
        return when (destination.tab) {
            AidenAppTabV3.CHATS -> when (destination.chatsSegment) {
                AidenChatsSegment.HOME -> AidenShellV3Content.UnpairedHome
                AidenChatsSegment.INBOX -> AidenShellV3Content.Inbox
                AidenChatsSegment.ALL -> AidenShellV3Content.AllChats
            }
            AidenAppTabV3.INBOX -> AidenShellV3Content.Inbox
            AidenAppTabV3.BOTS -> AidenShellV3Content.Bots
            AidenAppTabV3.WORKSPACES -> AidenShellV3Content.Workspaces
        }
    }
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
private const val RECENT_SEPARATOR = '|'

private fun aidenShellRecentId(prefix: String, instanceId: String, deviceId: String, objectId: String): String {
    val storageKey = sbtbiswas.AidenOnTheGo.models.AidenHostObjectId(
        instanceId = instanceId,
        deviceId = deviceId,
        objectId = objectId
    ).storageKey
    return "$prefix$RECENT_SEPARATOR$storageKey"
}

internal fun aidenShellRecentItemForChat(
    instanceId: String,
    deviceId: String,
    machineName: String,
    chatId: String,
    title: String,
    workspaceName: String?
): AidenDockRecentItem = AidenDockRecentItem(
    id = aidenShellRecentId(RECENT_CHAT_PREFIX, instanceId, deviceId, chatId),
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
    id = aidenShellRecentId(RECENT_BOT_PREFIX, instanceId, deviceId, botId),
    title = title.ifBlank { botId },
    subtitle = null,
    isBot = true,
    instanceId = instanceId,
    machineName = machineName
)

internal fun aidenShellRecentTarget(item: AidenDockRecentItem): AidenShellConversationTarget? {
    val separator = item.id.indexOf(RECENT_SEPARATOR)
    if (separator <= 0) return null
    val prefix = item.id.substring(0, separator)
    val hostId = sbtbiswas.AidenOnTheGo.models.AidenHostObjectId.fromStorageKey(
        item.id.substring(separator + 1)
    ) ?: return null
    if (hostId.instanceId != item.instanceId) return null
    return when (prefix) {
        RECENT_CHAT_PREFIX -> AidenShellConversationTarget.Chat(hostId.instanceId, hostId.objectId)
        RECENT_BOT_PREFIX -> AidenShellConversationTarget.Bot(hostId.instanceId, hostId.objectId)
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
@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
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
    modifier: Modifier = Modifier,
    onStartLiveVoice: ((instanceId: String?, chatId: String?, botId: String?) -> Unit)? = null,
    onNavigateToChatWithVoice: (String, Boolean) -> Unit = { chatId, _ -> onNavigateToChat(chatId) },
    onOpenDrawer: () -> Unit = {},
    useExternalNavigationChrome: Boolean = false
) {
    val resources = LocalResources.current
    val context = LocalContext.current
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    val keyboardController = LocalSoftwareKeyboardController.current
    val pushDrawerState = rememberAidenPushDrawerState()
    val uiScope = rememberCoroutineScope()
    val adaptiveLayout = currentAidenAdaptiveLayout()
    val compact = adaptiveLayout.layoutClass == AidenAdaptiveLayoutClass.COMPACT
    val imeVisible = WindowInsets.isImeVisible
    val showsCompactDock = compact && !imeVisible
    val dockClearance by animateDpAsState(
        targetValue = if (showsCompactDock) 60.dp else 0.dp,
        animationSpec = AidenMotion.smooth(reduceMotion),
        label = "shell_dock_clearance"
    )
    var isHomeComposerFocused by remember { mutableStateOf(false) }
    val visitPreferences = remember(context) {
        context.getSharedPreferences("aiden_shell_visits", Context.MODE_PRIVATE)
    }
    var lastHomeVisit by remember { mutableStateOf<Instant?>(null) }
    var homeFeed by remember { mutableStateOf<List<AidenHomeFeedEntry>>(emptyList()) }
    var refreshInFlight by remember { mutableStateOf(false) }
    var showsRunOnSheet by rememberSaveable { mutableStateOf(false) }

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
    val liveVoiceStarter = onStartLiveVoice
    val activeLiveVoiceOffered = aidenCanOfferLiveVoice(
        installation = activeInstallation,
        server = activeHostState?.serverInfo,
        isOnline = activeHostState?.isOnline == true
    )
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
    val keepAwakeIds = remember(registryStates, hostRegistry, activeInstallationId, activeKeepAwakeState.isHoldingAwake) {
        if (hostRegistry != null) {
            registryStates.filter { it.keepAwakeEnabled }.mapTo(HashSet()) { it.instanceId }
        } else {
            val id = activeInstallationId
            if (id != null && activeKeepAwakeState.isHoldingAwake) hashSetOf(id) else emptySet()
        }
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
    val activeRunOnMachineId = AidenRunOnResolver.defaultSelection(
        machines = machineSummaries,
        preferredId = effectiveSelectedMachineId
    )

    var composerText by rememberSaveable { mutableStateOf("") }
    var composerNotice by remember { mutableStateOf<String?>(null) }
    var isSending by remember { mutableStateOf(false) }
    var pendingBotDelete by remember { mutableStateOf<Pair<AidenHostObjectId, AidenBotSummary>?>(null) }
    var deletingBot by remember { mutableStateOf(false) }

    fun openDrawer() {
        keyboardController?.hide()
        if (useExternalNavigationChrome) {
            onOpenDrawer()
        } else {
            uiScope.launch { pushDrawerState.open(reduceMotion) }
        }
    }

    fun closeDrawer() {
        if (!useExternalNavigationChrome) {
            uiScope.launch { pushDrawerState.close(reduceMotion) }
        }
    }

    fun switchActiveHost(instanceId: String) {
        coordinator.switchActiveInstallation(instanceId, hostRegistry?.connection(instanceId))
    }

    fun selectTab(tab: AidenAppTabV3) {
        closeDrawer()
        when (tab) {
            AidenAppTabV3.INBOX -> {
                onChatsSegmentChange(AidenChatsSegment.INBOX)
                onShellTabChange(AidenAppTabV3.INBOX)
            }
            AidenAppTabV3.CHATS -> {
                if (chatsSegment != AidenChatsSegment.HOME) onChatsSegmentChange(AidenChatsSegment.HOME)
                onShellTabChange(AidenAppTabV3.CHATS)
            }
            else -> onShellTabChange(tab)
        }
    }

    fun openConversationTarget(
        target: AidenShellConversationTarget,
        recent: AidenDockRecentItem? = null
    ) {
        switchActiveHost(target.instanceId)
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
        explicitWorkspaceId: String? = null,
        startsVoice: Boolean = false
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
        } else if (startsVoice) {
            isSending = true
        }
        uiScope.launch {
            try {
                val chat = client.createChat(workspace.id, noWorkspace = workspace.noWorkspace)
                if (text.isNotEmpty()) {
                    client.startTurn(chat.id, AidenTurnStart(text = text))
                }
                switchActiveHost(instanceId)
                navigationStore.setSelectedWorkspaceId(instanceId, chat.workspaceId)
                navigationStore.setSelectedArea(instanceId, AidenProductArea.WORKSPACES)
                hostRegistry?.refresh(instanceId)
                composerText = ""
                composerNotice = null
                if (startsVoice) {
                    onNavigateToChatWithVoice(chat.id, true)
                } else {
                    onNavigateToChat(chat.id)
                }
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (error: Exception) {
                val message = error.message?.takeIf { it.isNotBlank() }
                    ?: resources.getString(R.string.shell_v3_error_create_chat, name)
                if (showSending) composerNotice = message else coordinator.presentError(message)
            } finally {
                if (showSending || startsVoice) isSending = false
            }
        }
    }

    fun openBotEditorOnActiveComputer() {
        val target = fallbackMachineId
        if (target != null) switchActiveHost(target)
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
    val homeRecentChats = remember(registryStates, preferences, hiddenMachineIds, archivedIdsByInstance) {
        registryStates.flatMap { state ->
            if (state.instanceId in hiddenMachineIds) return@flatMap emptyList()
            val archivedWorkspaceIds = archivedIdsByInstance[state.instanceId].orEmpty()
            val machineName = aidenShellMachineDisplayName(state.installation, preferences)
            val workspaceNames = state.workspaces.associate { it.id to AidenNoWorkspace.label(it) }
            state.chats
                .filterNot { it.workspaceId in archivedWorkspaceIds }
                .map { chat ->
                    AidenHomeRecentChat(
                        instanceId = state.instanceId,
                        chatId = chat.id,
                        title = chat.title.ifBlank { chat.id },
                        subtitle = "",
                        workspaceName = workspaceNames[chat.workspaceId],
                        machineName = machineName,
                        updatedAt = chat.updatedAt,
                        needsYou = chat.displayRowState == AidenChatRowState.NEEDS_APPROVAL ||
                            chat.displayRowState == AidenChatRowState.NEEDS_INPUT,
                        isRunning = chat.displayRowState == AidenChatRowState.WORKING
                    )
                }
        }.sortedWith(
            compareByDescending<AidenHomeRecentChat> { it.updatedAt ?: Instant.EPOCH }
                .thenBy { it.instanceId }
                .thenBy { it.chatId }
        ).take(AIDEN_HOME_RECENT_CHAT_LIMIT)
    }

    LaunchedEffect(content) {
        if (content == AidenShellV3Content.Home) {
            val stored = visitPreferences.getLong("last_home_visit", 0L)
            lastHomeVisit = stored.takeIf { it > 0L }?.let(Instant::ofEpochMilli)
            visitPreferences.edit { putLong("last_home_visit", Instant.now().toEpochMilli()) }
        }
    }

    val feedTargets: List<Pair<String, sbtbiswas.AidenOnTheGo.networking.AidenRemoteClient>> = remember(
        registryStates,
        hostRegistry
    ) {
        if (hostRegistry == null) {
            emptyList()
        } else {
            registryStates.filter { it.isOnline && it.serverInfo?.supportsBotProactive == true }
                .mapNotNull { state ->
                    val client = hostRegistry.connection(state.instanceId)?.client ?: return@mapNotNull null
                    state.instanceId to client
                }
        }
    }
    LaunchedEffect(feedTargets) {
        if (feedTargets.isEmpty()) {
            homeFeed = emptyList()
            return@LaunchedEffect
        }
        while (true) {
            val entries = ArrayList<AidenHomeFeedEntry>()
            feedTargets.forEach { (instanceId, client) ->
                try {
                    client.botRoutineNotifications().notifications.forEach { notification ->
                        entries += AidenHomeFeedEntry(instanceId = instanceId, notification = notification)
                    }
                } catch (cancelled: CancellationException) {
                    throw cancelled
                } catch (_: Exception) {
                    // A failed feed read keeps the last digest visible.
                }
            }
            homeFeed = entries
            delay(60_000)
        }
    }

    val runOnCopy = rememberAidenRunOnCopy()
    val activeRunActivity = remember(activeRunItems) {
        activeRunItems.groupBy { it.instanceId }.mapValues { (_, runs) ->
            AidenRunOnActivity(
                runningBots = runs.count { it.isBot },
                runningChats = runs.count { !it.isBot }
            )
        }
    }
    val runOnComputers = remember(machineSummaries, activeRunOnMachineId, activeRunActivity, now, runOnCopy) {
        AidenRunOnResolver.computers(
            machines = machineSummaries,
            selectedId = activeRunOnMachineId,
            activity = activeRunActivity,
            now = now,
            copy = runOnCopy
        )
    }

    fun refreshHosts() {
        val registry = hostRegistry ?: return
        if (refreshInFlight) return
        refreshInFlight = true
        uiScope.launch {
            try {
                registry.refreshAll().join()
            } finally {
                refreshInFlight = false
            }
        }
    }

    val homeState = AidenHomeScreenState(
        machines = machineSummaries,
        bots = homeBots,
        feed = homeFeed,
        activeRuns = activeRunItems,
        selectedMachineId = activeRunOnMachineId,
        lastVisit = lastHomeVisit,
        now = now,
        waitingChats = waitingChats,
        inboxNeedsYouCount = inboxState.needsYouCount,
        composerText = composerText,
        composerNotice = composerNotice,
        isSending = isSending,
        hiddenMachineIds = hiddenMachineIds,
        recentChats = homeRecentChats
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
        onVoiceInput = {
            startChat(
                prompt = null,
                targetInstanceId = activeRunOnMachineId,
                startsVoice = true
            )
        },
        onOpenActiveRun = { run -> openActiveRun(run) },
        onOpenChat = { instanceId, chatId ->
            val chat = homeRecentChats.firstOrNull {
                it.instanceId == instanceId && it.chatId == chatId
            }
            val recent = aidenShellRecentItemForChat(
                instanceId = instanceId,
                deviceId = deviceIdFor(instanceId),
                machineName = chat?.machineName ?: machineNameFor(instanceId),
                chatId = chatId,
                title = chat?.title ?: chatId,
                workspaceName = chat?.workspaceName
            )
            openConversationTarget(AidenShellConversationTarget.Chat(instanceId, chatId), recent)
        }
    )

    fun openRecent(item: AidenDockRecentItem) {
        aidenShellRecentTarget(item)?.let { target -> openConversationTarget(target) }
    }

    val showsFloatingRuns = content != AidenShellV3Content.Home &&
        content != AidenShellV3Content.UnpairedHome &&
        connectedRunItems.isNotEmpty()
    val tabStateHolder = rememberSaveableStateHolder()
    val density = LocalDensity.current
    val navBarBottomPx = WindowInsets.navigationBars.getBottom(density)
    var nonHomeBottomChromePx by remember { mutableIntStateOf(0) }
    val nonHomeBottomPadding = with(density) {
        (nonHomeBottomChromePx - navBarBottomPx).coerceAtLeast(0).toDp()
    }
    BackHandler(
        enabled = !useExternalNavigationChrome &&
            !pushDrawerState.isRevealed &&
            content == AidenShellV3Content.AllChats
    ) {
        onChatsSegmentChange(AidenChatsSegment.HOME)
    }
    val deckGroup = when (content) {
        AidenShellV3Content.UnpairedHome -> AidenShellV3DeckGroup.UNPAIRED_HOME
        AidenShellV3Content.Home,
        AidenShellV3Content.Inbox,
        AidenShellV3Content.AllChats -> AidenShellV3DeckGroup.CHATS
        AidenShellV3Content.Bots -> AidenShellV3DeckGroup.BOTS
        AidenShellV3Content.Workspaces -> AidenShellV3DeckGroup.WORKSPACES
    }
    var lastChatsContent by remember { mutableStateOf<AidenShellV3Content>(AidenShellV3Content.Home) }
    var lastChatsSegment by remember { mutableStateOf(destination.chatsSegment) }
    if (deckGroup == AidenShellV3DeckGroup.CHATS) {
        lastChatsContent = content
        lastChatsSegment = destination.chatsSegment
    }

    fun tabDeckTransform(): ContentTransform = if (reduceMotion) {
        ContentTransform(EnterTransition.None, ExitTransition.None, sizeTransform = null)
    } else {
        ContentTransform(
            targetContentEnter = fadeIn(
                tween(
                    durationMillis = AidenMotion.TabCrossfadeDurationMillis,
                    easing = FastOutSlowInEasing
                )
            ),
            initialContentExit = fadeOut(
                tween(
                    durationMillis = 10,
                    delayMillis = AidenMotion.TabCrossfadeDurationMillis
                )
            ),
            targetContentZIndex = 1f,
            sizeTransform = null
        )
    }

    @Composable
    fun ShellBody(bodyModifier: Modifier = Modifier) {
        Box(
            bodyModifier
                .fillMaxSize()
                .background(palette.canvas)
        ) {
            AnimatedContent(
                targetState = deckGroup,
                transitionSpec = { tabDeckTransform() },
                label = "shell_v3_deck_group",
                modifier = Modifier
                    .fillMaxSize()
                    .windowInsetsPadding(WindowInsets.navigationBars.union(WindowInsets.ime))
            ) { shownGroup ->
                when (shownGroup) {
                    AidenShellV3DeckGroup.UNPAIRED_HOME -> {
                        tabStateHolder.SaveableStateProvider(AidenShellV3Content.UnpairedHome.toString()) {
                            Box(
                                modifier = Modifier
                                    .fillMaxSize()
                                    .background(palette.canvas)
                            ) {
                                AidenHomeScreen(
                                    state = AidenHomeScreenState(now = now),
                                    actions = AidenHomeActions(
                                        onOpenDrawer = ::openDrawer,
                                        onOpenSettings = onOpenSettings,
                                        onAddComputer = onPairDesktop
                                    ),
                                    applyBottomSystemInsets = false,
                                    bottomExtraClearance = dockClearance,
                                    modifier = Modifier.fillMaxSize()
                                )
                            }
                        }
                    }
                    AidenShellV3DeckGroup.CHATS -> {
                        Column(
                            modifier = Modifier
                                .fillMaxSize()
                                .background(palette.canvas)
                        ) {
                            AidenShellV3ChatsHeader(
                                selectedSegment = lastChatsSegment,
                                needsYouCount = inboxState.needsYouCount,
                                hasComputers = installations.isNotEmpty(),
                                onSelectSegment = onChatsSegmentChange,
                                onOpenDrawer = ::openDrawer,
                                onCompose = {
                                    if (installations.isEmpty()) onPairDesktop() else startChat(prompt = null)
                                }
                            )
                            AnimatedContent(
                                targetState = lastChatsContent,
                                transitionSpec = { tabDeckTransform() },
                                label = "shell_v3_chats_deck",
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .weight(1f)
                            ) { shownChats ->
                                tabStateHolder.SaveableStateProvider(shownChats.toString()) {
                                    Column(
                                        modifier = Modifier
                                            .fillMaxSize()
                                            .background(palette.canvas)
                                    ) {
                                        when (shownChats) {
                                            AidenShellV3Content.Home -> {
                                                AidenHomeScreen(
                                                    state = homeState,
                                                    actions = homeActions,
                                                    coordinator = coordinator,
                                                    showTopBar = false,
                                                    applyBottomSystemInsets = false,
                                                    showBottomRunsAccessory = !isHomeComposerFocused,
                                                    liveVoiceAvailable = activeLiveVoiceOffered && liveVoiceStarter != null,
                                                    onStartLiveVoice = liveVoiceStarter?.let { starter ->
                                                        { starter(activeInstallationId, null, null) }
                                                    },
                                                    onComposerFocusedChange = { isHomeComposerFocused = it },
                                                    bottomExtraClearance = dockClearance,
                                                    modifier = Modifier.fillMaxSize()
                                                )
                                            }
                                            AidenShellV3Content.Inbox -> {
                                                AidenInboxTabScreen(
                                                    store = unifiedInboxStore,
                                                    onOpenEntry = { entry -> openInboxEntry(entry) },
                                                    modifier = Modifier.fillMaxSize(),
                                                    onOpenMachines = onOpenMachines,
                                                    onAddComputer = onPairDesktop,
                                                    onCatchUp = { startCatchUpAndOpen() },
                                                    onSelectMachine = unifiedInboxStore::selectMachine,
                                                    isRefreshing = refreshInFlight,
                                                    onRefresh = { refreshHosts() },
                                                    bottomContentPadding = nonHomeBottomPadding,
                                                    includeRunningInAll = !showsFloatingRuns
                                                )
                                            }
                                            AidenShellV3Content.AllChats -> {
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
                                                    modifier = Modifier.fillMaxSize(),
                                                    onRefresh = { refreshHosts() },
                                                    isRefreshing = refreshInFlight,
                                                    initialSegment = AidenChatsSegment.ALL,
                                                    showSegmentRow = false,
                                                    onSegmentChange = onChatsSegmentChange,
                                                    contentWindowInsets = WindowInsets(0, 0, 0, 0),
                                                    bottomContentPadding = nonHomeBottomPadding,
                                                    showComposeButton = false,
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
                                            else -> Unit
                                        }
                                    }
                                }
                            }
                        }
                    }
                    AidenShellV3DeckGroup.BOTS -> {
                        tabStateHolder.SaveableStateProvider(AidenShellV3Content.Bots.toString()) {
                            Column(
                                modifier = Modifier
                                    .fillMaxSize()
                                    .background(palette.canvas)
                            ) {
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
                                        switchActiveHost(hostId.instanceId)
                                        onNavigateToBotProfile(bot.id)
                                    },
                                    onNewBot = { openBotEditorOnActiveComputer() },
                                    onAddComputer = onPairDesktop,
                                    modifier = Modifier.fillMaxSize(),
                                    onOpenBotMemory = { hostId, bot ->
                                        switchActiveHost(hostId.instanceId)
                                        onNavigateToBotMemory(bot.id)
                                    },
                                    onOpenBotAdvanced = { hostId, bot ->
                                        switchActiveHost(hostId.instanceId)
                                        onNavigateToBotProfile(bot.id)
                                    },
                                    onDeleteBot = { hostId, bot ->
                                        pendingBotDelete = hostId to bot
                                    },
                                    onRefresh = { refreshHosts() },
                                    isRefreshing = refreshInFlight,
                                    coordinator = coordinator,
                                    contentWindowInsets = WindowInsets(0, 0, 0, 0),
                                    onOpenDrawer = ::openDrawer,
                                    showTopBar = true,
                                    bottomContentPadding = nonHomeBottomPadding
                                )
                            }
                        }
                    }
                    AidenShellV3DeckGroup.WORKSPACES -> {
                        tabStateHolder.SaveableStateProvider(AidenShellV3Content.Workspaces.toString()) {
                            Column(
                                modifier = Modifier
                                    .fillMaxSize()
                                    .background(palette.canvas)
                            ) {
                                AidenWorkspacesTabScreen(
                                    machines = workspaceMachines,
                                    onOpenWorkspace = { hostId, workspace ->
                                        switchActiveHost(hostId.instanceId)
                                        navigationStore.setSelectedWorkspaceId(hostId.instanceId, workspace.id)
                                        onNavigateToWorkspace(workspace.id)
                                    },
                                    onOpenFiles = { hostId, workspace ->
                                        switchActiveHost(hostId.instanceId)
                                        onNavigateToWorkspaceFiles(workspace.id)
                                    },
                                    onOpenGit = { hostId, workspace ->
                                        switchActiveHost(hostId.instanceId)
                                        onNavigateToWorkspaceGit(workspace.id)
                                    },
                                    onOpenArtifacts = { hostId, workspace ->
                                        switchActiveHost(hostId.instanceId)
                                        onNavigateToWorkspaceArtifacts(workspace.id)
                                    },
                                    onNewChat = { startChat(prompt = null) },
                                    onNewWorktree = {
                                        coordinator.presentError(
                                            resources.getString(R.string.shell_v3_worktree_unavailable)
                                        )
                                    },
                                    onAddComputer = onPairDesktop,
                                    modifier = Modifier.fillMaxSize(),
                                    onRefresh = { refreshHosts() },
                                    isRefreshing = refreshInFlight,
                                    contentWindowInsets = WindowInsets(0, 0, 0, 0),
                                    onOpenDrawer = ::openDrawer,
                                    showTopBar = true,
                                    bottomContentPadding = nonHomeBottomPadding
                                )
                            }
                        }
                    }
                }
            }

            // Bottom floating chrome: running accessory (for non-Home tabs) + borderless dock.
            val showsNonHomeBottomFade = (showsFloatingRuns && (!compact || !imeVisible)) ||
                (showsCompactDock && content != AidenShellV3Content.Home)
            Column(
                horizontalAlignment = Alignment.CenterHorizontally,
                modifier = Modifier
                    .align(Alignment.BottomCenter)
                    .fillMaxWidth()
                    .onSizeChanged { size ->
                        nonHomeBottomChromePx = size.height
                    }
                    .then(
                        if (showsNonHomeBottomFade) {
                            Modifier.background(
                                Brush.verticalGradient(
                                    0f to palette.canvas.copy(alpha = 0f),
                                    0.32f to palette.canvas.copy(alpha = 0.88f),
                                    1f to palette.canvas.copy(alpha = 0.96f)
                                )
                            )
                        } else {
                            Modifier
                        }
                    )
            ) {
                if (showsNonHomeBottomFade) {
                    Spacer(Modifier.height(14.dp))
                }
                AnimatedVisibility(
                    visible = showsFloatingRuns && (!compact || !imeVisible),
                    enter = if (reduceMotion) {
                        fadeIn(AidenMotion.short(true))
                    } else {
                        slideInVertically(AidenMotion.smooth(false)) { it / 2 } + fadeIn(AidenMotion.short(false))
                    },
                    exit = if (reduceMotion) {
                        fadeOut(AidenMotion.short(true))
                    } else {
                        slideOutVertically(AidenMotion.short(false)) { it / 2 } + fadeOut(AidenMotion.short(false))
                    }
                ) {
                    AidenRunningAccessory(
                        runs = connectedRunItems,
                        onOpenRun = { run -> openActiveRun(run) },
                        modifier = Modifier
                            .padding(horizontal = 16.dp, vertical = 4.dp)
                            .then(if (!showsCompactDock) Modifier.navigationBarsPadding().padding(bottom = 8.dp) else Modifier)
                    )
                }
                AnimatedVisibility(
                    visible = showsCompactDock,
                    enter = if (reduceMotion) {
                        fadeIn(AidenMotion.short(true))
                    } else {
                        slideInVertically(AidenMotion.smooth(false)) { it } + fadeIn(AidenMotion.short(false))
                    },
                    exit = if (reduceMotion) {
                        fadeOut(AidenMotion.short(true))
                    } else {
                        slideOutVertically(AidenMotion.short(false)) { it } + fadeOut(AidenMotion.short(false))
                    }
                ) {
                    AidenDock(
                        selection = selectedDrawerTab,
                        needsYouCount = inboxState.needsYouCount,
                        onSelect = { tab -> selectTab(tab) },
                        recents = recents,
                        onOpenRecent = { item -> openRecent(item) },
                        onNewChatFooter = { startChat(prompt = null) },
                        showAuxiliaryActions = false
                    )
                }
            }
        }
    }

    if (useExternalNavigationChrome) {
        ShellBody(modifier)
    } else {
        AidenPushDrawerContainer(
            state = pushDrawerState,
            pushesContent = compact,
            gesturesEnabled = true,
            onOpenStart = { keyboardController?.hide() },
            modifier = modifier.fillMaxSize(),
            drawerContent = {
                AidenDrawerContent(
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
                        switchActiveHost(machine.instanceId)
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
                    usageEnabled = onOpenUsage != null,
                    recentChats = recents.filter { !it.isBot },
                    onOpenRecent = { item ->
                        closeDrawer()
                        openRecent(item)
                    },
                    onShowAllChats = {
                        closeDrawer()
                        onChatsSegmentChange(AidenChatsSegment.ALL)
                        onShellTabChange(AidenAppTabV3.CHATS)
                    },
                    onNewChat = {
                        closeDrawer()
                        startChat(prompt = null)
                    },
                    onOpenComputersSheet = {
                        closeDrawer()
                        showsRunOnSheet = true
                    }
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
                        adaptiveLayout = adaptiveLayout,
                        needsYouCount = inboxState.needsYouCount
                    )
                }
                ShellBody(Modifier.weight(1f).fillMaxSize())
            }
        }
    }

    if (showsRunOnSheet) {
        AidenRunOnSheet(
            computers = runOnComputers,
            onSelect = { computer ->
                selectedMachineId = computer.id
                machinePreferencesStore?.setDefaultRunOn(computer.id)
                showsRunOnSheet = false
            },
            onAddComputer = {
                showsRunOnSheet = false
                onPairDesktop()
            },
            onManageComputers = {
                showsRunOnSheet = false
                onOpenMachines()
            },
            onDismiss = { showsRunOnSheet = false }
        )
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
                                val connection = hostRegistry?.connection(hostId.instanceId)
                                val client = connection?.client
                                if (connection == null || client == null) {
                                    coordinator.presentError(resources.getString(R.string.bot_delete_connect))
                                } else {
                                    coordinator.deleteBot(connection.pairing, client, bot.id, AidenRemoteBotDeleter)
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

/**
 * Calm iOS-parity single-row top bar shared by Home (`All`) and `Inbox`:
 * circular hamburger on the left, compact `[ All | Inbox • ]` capsule pill in
 * the center, and circular Compose (or Add Computer) button on the right.
 */
@Composable
private fun AidenShellV3ChatsHeader(
    selectedSegment: AidenChatsSegment,
    needsYouCount: Int,
    hasComputers: Boolean,
    onSelectSegment: (AidenChatsSegment) -> Unit,
    onOpenDrawer: () -> Unit,
    onCompose: () -> Unit
) {
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        modifier = Modifier
            .fillMaxWidth()
            .statusBarsPadding()
            .padding(horizontal = 16.dp, vertical = 6.dp)
    ) {
        AidenShellRoundIconButton(
            icon = Icons.Default.Menu,
            contentDescription = stringResource(R.string.shell_v3_open_menu),
            onClick = onOpenDrawer
        )
        Box(
            modifier = Modifier.weight(1f),
            contentAlignment = Alignment.Center
        ) {
            AidenShellChatsFilterPill(
                isInboxSelected = selectedSegment == AidenChatsSegment.INBOX,
                isAllChatsList = selectedSegment == AidenChatsSegment.ALL,
                needsYouCount = needsYouCount,
                onSelectAll = { onSelectSegment(AidenChatsSegment.HOME) },
                onSelectInbox = { onSelectSegment(AidenChatsSegment.INBOX) }
            )
        }
        AidenShellRoundIconButton(
            icon = if (hasComputers) Icons.Outlined.Edit else Icons.Outlined.Add,
            contentDescription = stringResource(
                if (hasComputers) R.string.workspace_new_chat else R.string.home_add_computer
            ),
            onClick = onCompose
        )
    }
}

/**
 * Compact 2-segment `[ All | Inbox • ]` capsule matching iOS `AidenChatsFilterPicker`:
 * chosen side rests in the dock's subtle neutral pill, and Inbox shows a crisp 7dp dot
 * whenever chats wait on the user.
 */
@Composable
private fun AidenShellChatsFilterPill(
    isInboxSelected: Boolean,
    isAllChatsList: Boolean,
    needsYouCount: Int,
    onSelectAll: () -> Unit,
    onSelectInbox: () -> Unit
) {
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    val haptics = LocalAidenHaptics.current
    val allLabel = stringResource(R.string.chats_segment_all)
    val inboxLabel = stringResource(R.string.chats_segment_inbox)
    val inboxAccessibility = if (needsYouCount > 0) {
        stringResource(
            R.string.dock_tab_with_count,
            inboxLabel,
            pluralStringResource(R.plurals.dock_chats_need_you, needsYouCount, needsYouCount)
        )
    } else {
        inboxLabel
    }

    Surface(
        shape = CircleShape,
        color = palette.raised.copy(alpha = 0.94f),
        border = BorderStroke(0.75.dp, palette.foreground.copy(alpha = 0.08f))
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier
                .selectableGroup()
                .padding(3.dp)
        ) {
            AidenShellChatsFilterSegment(
                label = allLabel,
                accessibilityLabel = allLabel,
                selected = !isInboxSelected,
                showsDot = false,
                reduceMotion = reduceMotion,
                onClick = {
                    if (isInboxSelected || isAllChatsList) {
                        haptics.selection()
                        onSelectAll()
                    }
                }
            )
            AidenShellChatsFilterSegment(
                label = inboxLabel,
                accessibilityLabel = inboxAccessibility,
                selected = isInboxSelected,
                showsDot = needsYouCount > 0,
                reduceMotion = reduceMotion,
                onClick = {
                    if (!isInboxSelected) {
                        haptics.selection()
                        onSelectInbox()
                    }
                }
            )
        }
    }
}

@Composable
private fun AidenShellChatsFilterSegment(
    label: String,
    accessibilityLabel: String,
    selected: Boolean,
    showsDot: Boolean,
    reduceMotion: Boolean,
    onClick: () -> Unit
) {
    val palette = AidenTheme.palette
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    val fill by animateColorAsState(
        targetValue = if (selected) palette.foreground.copy(alpha = 0.09f) else Color.Transparent,
        animationSpec = AidenMotion.nonSpatial(reduceMotion),
        label = "chats_filter_pill_fill"
    )
    val ink by animateColorAsState(
        targetValue = if (selected) palette.foreground else palette.secondary,
        animationSpec = AidenMotion.nonSpatial(reduceMotion),
        label = "chats_filter_pill_ink"
    )
    Box(
        contentAlignment = Alignment.Center,
        modifier = Modifier
            .heightIn(min = AidenUi.MinimumTouchTarget)
            .clip(CircleShape)
            .background(fill)
            .then(if (focused) Modifier.border(2.dp, palette.focusRing, CircleShape) else Modifier)
            .tactilePress(interaction, targetScale = 0.96f)
            .selectable(
                selected = selected,
                role = Role.Tab,
                interactionSource = interaction,
                indication = ripple(),
                onClick = onClick
            )
            .semantics(mergeDescendants = true) {
                this.selected = selected
                contentDescription = accessibilityLabel
            }
            .padding(horizontal = 16.dp)
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            modifier = Modifier.clearAndSetSemantics {}
        ) {
            Text(
                text = label,
                style = MaterialTheme.typography.titleSmall,
                fontWeight = FontWeight.SemiBold,
                color = ink,
                maxLines = 1
            )
            if (showsDot) {
                Box(
                    modifier = Modifier
                        .size(7.dp)
                        .clip(CircleShape)
                        .background(palette.danger)
                )
            }
        }
    }
}
