package sbtbiswas.AidenOnTheGo

import android.content.Intent
import android.content.pm.ApplicationInfo
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.outlined.Folder
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.res.stringResource
import androidx.lifecycle.viewmodel.compose.viewModel
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotEditorScreen
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotHatchMachineOption
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotMemoryScreen
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotWatchesScreen
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotPeersScreen
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotRoutineModelsScreen
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotOpenWorkScreen
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotProfileScreen
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotsViewModel
import sbtbiswas.AidenOnTheGo.features.bots.AidenRemoteBotDeleter
import sbtbiswas.AidenOnTheGo.features.chat.AidenBotChatRoute
import sbtbiswas.AidenOnTheGo.features.chat.AidenChatDetailScreen
import sbtbiswas.AidenOnTheGo.features.demo.AidenDemoBootstrap
import sbtbiswas.AidenOnTheGo.features.demo.AidenDemoRoute
import sbtbiswas.AidenOnTheGo.features.demo.AidenDemoSession
import sbtbiswas.AidenOnTheGo.features.livevoice.AidenLiveVoiceRoute
import sbtbiswas.AidenOnTheGo.features.livevoice.aidenCanOfferLiveVoice
import sbtbiswas.AidenOnTheGo.features.remote.AidenInstallationsScreen
import sbtbiswas.AidenOnTheGo.features.remote.AidenPairDesktopScreen
import sbtbiswas.AidenOnTheGo.features.settings.AidenSettingsComputerOption
import sbtbiswas.AidenOnTheGo.features.settings.AidenSettingsDestination
import sbtbiswas.AidenOnTheGo.features.settings.AidenSettingsScreen
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenGitScreen
import sbtbiswas.AidenOnTheGo.features.scheduled.AidenScheduledMachineOption
import sbtbiswas.AidenOnTheGo.features.scheduled.AidenScheduledRunIdempotencyKeys
import sbtbiswas.AidenOnTheGo.features.scheduled.AidenScheduledTasksScreen
import sbtbiswas.AidenOnTheGo.features.shell.AidenBotsAvailability
import sbtbiswas.AidenOnTheGo.features.shell.AidenCatchUpFinishedScreen
import sbtbiswas.AidenOnTheGo.features.shell.AidenChatsSegment
import sbtbiswas.AidenOnTheGo.features.shell.AidenDrawerContent
import sbtbiswas.AidenOnTheGo.features.shell.AidenMachineDetailScreen
import sbtbiswas.AidenOnTheGo.features.shell.AidenMachinesScreen
import sbtbiswas.AidenOnTheGo.features.shell.AidenPushDrawerContainer
import sbtbiswas.AidenOnTheGo.features.shell.AidenSearchScreen
import sbtbiswas.AidenOnTheGo.features.shell.AidenShellConversationTarget
import sbtbiswas.AidenOnTheGo.features.shell.LocalAidenAppScope
import sbtbiswas.AidenOnTheGo.features.shell.LocalAidenHomeChatSendCache
import sbtbiswas.AidenOnTheGo.features.shell.aidenShellDrawerPinRows
import sbtbiswas.AidenOnTheGo.features.shell.aidenShellMachineDisplayName
import sbtbiswas.AidenOnTheGo.features.shell.aidenShellRecentItemForChat
import sbtbiswas.AidenOnTheGo.features.shell.aidenShellRecentTarget
import sbtbiswas.AidenOnTheGo.features.shell.aidenShellSearchIndex
import sbtbiswas.AidenOnTheGo.features.shell.rememberAidenPushDrawerState
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenUsageScreen
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenWorkspaceArtifactsScreen
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenWorkspaceDetailScreen
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenWorkspaceEnvironmentScreen
import sbtbiswas.AidenOnTheGo.features.workspaces.aidenWorkspaceChatRowStates
import sbtbiswas.AidenOnTheGo.models.AidenAppTabV3
import sbtbiswas.AidenOnTheGo.models.AidenBotDeepLinkResolution
import sbtbiswas.AidenOnTheGo.models.AidenDockRecentItem
import sbtbiswas.AidenOnTheGo.models.AidenDockRecentKind
import sbtbiswas.AidenOnTheGo.models.AidenDockRecents
import sbtbiswas.AidenOnTheGo.models.AidenDrawerMachines
import sbtbiswas.AidenOnTheGo.models.AidenDrawerPinKind
import sbtbiswas.AidenOnTheGo.models.AidenCatchUpEnding
import sbtbiswas.AidenOnTheGo.models.AidenMachinePreferencesSnapshot
import sbtbiswas.AidenOnTheGo.models.AidenNoWorkspace
import sbtbiswas.AidenOnTheGo.models.AidenSearchResult
import sbtbiswas.AidenOnTheGo.models.AidenTurnStart
import sbtbiswas.AidenOnTheGo.models.AidenWorkspace
import sbtbiswas.AidenOnTheGo.models.aidenResolvedBotDeepLink
import sbtbiswas.AidenOnTheGo.notifications.AidenDeepLink
import sbtbiswas.AidenOnTheGo.notifications.AidenNavigationDestination
import sbtbiswas.AidenOnTheGo.notifications.AidenNavigationRequest
import sbtbiswas.AidenOnTheGo.notifications.AidenNewChatLinkConsent
import sbtbiswas.AidenOnTheGo.notifications.AidenExternalNewChatQueue
import sbtbiswas.AidenOnTheGo.features.remote.pairing
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability
import sbtbiswas.AidenOnTheGo.features.remote.AidenConnectionState
import sbtbiswas.AidenOnTheGo.features.remote.AidenHostSummaryState
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.isActive
import sbtbiswas.AidenOnTheGo.navigation.AidenNavigationHost
import sbtbiswas.AidenOnTheGo.navigation.AidenNavigationStack
import sbtbiswas.AidenOnTheGo.navigation.LocalAidenShowsUpNavigation
import sbtbiswas.AidenOnTheGo.navigation.rememberAidenNavigator
import sbtbiswas.AidenOnTheGo.navigation.AidenScreen
import sbtbiswas.AidenOnTheGo.navigation.AidenSettingsPage
import sbtbiswas.AidenOnTheGo.intents.AidenIntentCatalogSnapshot
import sbtbiswas.AidenOnTheGo.persistence.AidenProductArea
import sbtbiswas.AidenOnTheGo.ui.theme.AidenAdaptiveLayoutClass
import sbtbiswas.AidenOnTheGo.ui.theme.AidenAmbientActivity
import sbtbiswas.AidenOnTheGo.ui.theme.AidenEmptyState
import sbtbiswas.AidenOnTheGo.ui.theme.AidenNavigationRail
import sbtbiswas.AidenOnTheGo.ui.theme.AidenNavigationTab
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.LocalAidenAmbientActivity
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import sbtbiswas.AidenOnTheGo.ui.theme.currentAidenAdaptiveLayout
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleEventEffect
import kotlinx.coroutines.launch
import sbtbiswas.AidenOnTheGo.notifications.AidenScheduledRunNotifier

class MainActivity : ComponentActivity() {
    private val pendingNavigationRequest = mutableStateOf<AidenNavigationRequest?>(null)
    private var pendingDeepLink: String? = null
    private val newChatConsent = AidenNewChatLinkConsent()
    private val externalNewChats = AidenExternalNewChatQueue()
    private var lastExternalNewChat: AidenNavigationRequest? = null
    private lateinit var activeContainer: AidenAppContainer

    override fun onResume() {
        super.onResume()
        activeContainer.networkAvailability.recheck()
    }

    @OptIn(ExperimentalMaterial3Api::class)
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()

        val app = application as AidenOnTheGoApp
        val isDebuggable = (applicationInfo.flags and ApplicationInfo.FLAG_DEBUGGABLE) != 0
        val demoLaunch = AidenDemoBootstrap.fromIntent(intent, isDebuggable)
        activeContainer = if (demoLaunch != null) {
            app.demoContainer(demoLaunch)
        } else {
            app.container
        }
        val container = activeContainer
        val demoSession: AidenDemoSession? = container.demoSession
        val installationStore = container.installationStore
        val chatCache = container.chatCache
        val draftStore = container.draftStore
        val navigationStore = container.navigationStore
        val appearanceStore = container.appearanceStore
        val voiceInputStore = container.voiceInputStore
        val settingsStore = container.settingsStore
        val liveNotificationManager = container.liveNotificationManager
        val networkAvailability = container.networkAvailability
        val coordinator = container.coordinator
        val hostRegistry = container.hostRegistry
        val machinePreferencesStore = container.machinePreferencesStore
        val drawerPinsStore = container.drawerPinsStore
        val navigationV3Store = container.navigationV3Store
        val unifiedInboxStore = container.unifiedInboxStore
        // A recreated Activity keeps its intent; re-reading it would replay the
        // link (and create another chat for a new-chat link). Only an unhandled
        // request survives recreation.
        acceptDeepLink(
            if (savedInstanceState == null) intent?.dataString
            else savedInstanceState.getString(PENDING_DEEP_LINK_KEY)
        )

        setContent {
            val appearanceConfig by appearanceStore.config.collectAsStateWithLifecycle()
            val connectionState by coordinator.connectionState.collectAsStateWithLifecycle()
            val workspaces by coordinator.workspaces.collectAsStateWithLifecycle()
            val hasCompletedWorkspaceRefresh by coordinator.hasCompletedWorkspaceRefresh.collectAsStateWithLifecycle()
            val activeInstallationId by installationStore.activeInstallationId.collectAsStateWithLifecycle()
            val installations by installationStore.installations.collectAsStateWithLifecycle()
            val hostStates by hostRegistry.hostStates.collectAsStateWithLifecycle()
            val machinePreferences by machinePreferencesStore.snapshot.collectAsStateWithLifecycle()
            val drawerPins by drawerPinsStore.pins.collectAsStateWithLifecycle()
            val inboxState by unifiedInboxStore.state.collectAsStateWithLifecycle()
            val archivedIdsByInstance by coordinator.archiveStore.workspaceIDsByInstance.collectAsStateWithLifecycle()
            var shellTab by rememberSaveable { mutableStateOf(AidenAppTabV3.CHATS) }
            var shellChatsSegment by rememberSaveable { mutableStateOf(AidenChatsSegment.HOME) }
            val shellScope = rememberCoroutineScope()
            val navigator = rememberAidenNavigator()
            fun push(screen: AidenScreen) = navigator.push(screen)
            val adaptiveLayout = currentAidenAdaptiveLayout()
            val keyboardController = LocalSoftwareKeyboardController.current
            val pushDrawerState = rememberAidenPushDrawerState()
            val navigationV3Snapshot by navigationV3Store.snapshot.collectAsStateWithLifecycle()
            var currentReduceMotion by remember { mutableStateOf(false) }
            var drawerCreateChatInFlight by remember { mutableStateOf(false) }
            var scheduledAskAidenInFlight by remember { mutableStateOf(false) }
            fun closeDrawer() {
                shellScope.launch { pushDrawerState.close(currentReduceMotion) }
            }
            fun openDrawer() {
                keyboardController?.hide()
                shellScope.launch { pushDrawerState.open(currentReduceMotion) }
            }
            fun activateHost(instanceId: String) {
                coordinator.switchActiveInstallation(instanceId, hostRegistry.connection(instanceId))
            }
            fun selectShellTab(tab: AidenAppTabV3) {
                shellTab = tab
                if (tab == AidenAppTabV3.INBOX) {
                    shellChatsSegment = AidenChatsSegment.INBOX
                } else if (tab == AidenAppTabV3.CHATS && shellChatsSegment != AidenChatsSegment.HOME) {
                    shellChatsSegment = AidenChatsSegment.HOME
                }
                shellScope.launch {
                    navigationV3Store.update { snapshot -> snapshot.copy(tab = tab) }
                }
            }
            fun selectChatsSegment(segment: AidenChatsSegment) {
                shellChatsSegment = segment
                val tab = if (segment == AidenChatsSegment.INBOX) {
                    AidenAppTabV3.INBOX
                } else {
                    AidenAppTabV3.CHATS
                }
                shellTab = tab
                shellScope.launch {
                    navigationV3Store.update { snapshot -> snapshot.copy(tab = tab) }
                }
            }
            val currentScene = sbtbiswas.AidenOnTheGo.navigation.aidenNavigationScene(
                navigator.stack,
                adaptiveLayout
            )
            val shellVisible = currentScene is sbtbiswas.AidenOnTheGo.navigation.AidenNavigationScene.ListDetail ||
                currentScene == sbtbiswas.AidenOnTheGo.navigation.AidenNavigationScene.Single(AidenScreen.ProductShell)
            LaunchedEffect(navigator.stack.current, inboxState.catchUpCurrent, inboxState.catchUpQueue, activeInstallationId) {
                val queue = inboxState.catchUpQueue ?: return@LaunchedEffect
                val currentEntry = queue.current
                val screen = navigator.stack.current
                val stillInCatchUpDestination = when (screen) {
                    is AidenScreen.CatchUpFinished -> true
                    is AidenScreen.ChatDetail -> currentEntry != null &&
                        !currentEntry.isBot &&
                        currentEntry.id == screen.chatId &&
                        currentEntry.instanceId == activeInstallationId
                    is AidenScreen.BotChat -> currentEntry != null &&
                        currentEntry.isBot &&
                        (currentEntry.botSummary?.id ?: currentEntry.id) == screen.botId &&
                        currentEntry.instanceId == activeInstallationId
                    else -> false
                }
                if (!stillInCatchUpDestination) {
                    unifiedInboxStore.finishCatchUp()
                    unifiedInboxStore.dismissCatchUpEnding()
                }
            }
            fun selectShellArea(tab: AidenAppTabV3) {
                closeDrawer()
                when (tab) {
                    AidenAppTabV3.INBOX -> selectChatsSegment(AidenChatsSegment.INBOX)
                    AidenAppTabV3.CHATS -> {
                        if (shellChatsSegment != AidenChatsSegment.HOME) {
                            selectChatsSegment(AidenChatsSegment.HOME)
                        } else {
                            selectShellTab(AidenAppTabV3.CHATS)
                        }
                    }
                    else -> selectShellTab(tab)
                }
                if (!shellVisible) {
                    navigator.navigate(AidenNavigationStack.Root)
                }
            }
            val selectedDrawerTab = if (
                shellTab == AidenAppTabV3.INBOX ||
                (shellTab == AidenAppTabV3.CHATS && shellChatsSegment == AidenChatsSegment.INBOX)
            ) {
                AidenAppTabV3.INBOX
            } else {
                shellTab
            }
            val selectedRailTab = when (selectedDrawerTab) {
                AidenAppTabV3.INBOX -> AidenNavigationTab.INBOX
                AidenAppTabV3.CHATS -> AidenNavigationTab.CHATS
                AidenAppTabV3.BOTS -> AidenNavigationTab.BOTS
                AidenAppTabV3.WORKSPACES -> AidenNavigationTab.WORKSPACES
            }
            val keepAwakeIds = remember(hostStates) {
                hostStates.filter { it.keepAwakeEnabled }.mapTo(HashSet()) { it.instanceId }
            }
            val drawerMachines = remember(installations, hostStates, machinePreferences, keepAwakeIds) {
                AidenDrawerMachines.build(
                    installations = installations,
                    onlineInstanceIds = hostStates.filter { it.isOnline }.mapTo(mutableSetOf()) { it.instanceId },
                    revokedInstanceIds = hostStates.filter { it.isRevoked }.mapTo(mutableSetOf()) { it.instanceId },
                    keepAwakeInstanceIds = keepAwakeIds,
                    activeRunsByInstance = hostStates.associate { it.instanceId to it.activeRunCount },
                    needsYouByInstance = hostStates.associate { it.instanceId to it.needsYouCount },
                    machineKinds = machinePreferences.machines.mapValues { it.value.kind },
                    machineFinishes = machinePreferences.machines.mapValues { it.value.finish }
                )
            }
            val drawerPinRows = remember(drawerPins, hostStates) {
                aidenShellDrawerPinRows(drawerPins, hostStates)
            }
            val drawerRecents = remember(
                hostStates,
                machinePreferences,
                archivedIdsByInstance,
                navigationV3Snapshot.recentDestinations
            ) {
                aidenBuildDrawerRecents(
                    hostStates = hostStates,
                    machinePreferences = machinePreferences,
                    archivedWorkspaceIdsByInstance = archivedIdsByInstance,
                    persistedRecents = navigationV3Snapshot.recentDestinations
                )
            }
            val ambientActivity = when {
                inboxState.needsYouCount > 0 -> AidenAmbientActivity.NEEDS_YOU
                hostStates.any { it.activeRunCount > 0 } -> AidenAmbientActivity.WORKING
                else -> AidenAmbientActivity.IDLE
            }
            LaunchedEffect(Unit) {
                navigationV3Store.load(
                    installations = installationStore.installations.value,
                    selectedInstanceId = installationStore.activeInstallationId.value
                )
            }
            LaunchedEffect(demoSession?.launch) {
                val session = demoSession ?: return@LaunchedEffect
                fun resetToTab(tab: AidenAppTabV3, segment: AidenChatsSegment) {
                    shellTab = tab
                    shellChatsSegment = segment
                    navigator.navigate(AidenNavigationStack.Root)
                }
                when (val route = session.route) {
                    AidenDemoRoute.Home -> resetToTab(AidenAppTabV3.CHATS, AidenChatsSegment.HOME)
                    AidenDemoRoute.Inbox -> resetToTab(AidenAppTabV3.INBOX, AidenChatsSegment.INBOX)
                    AidenDemoRoute.Chats -> resetToTab(AidenAppTabV3.CHATS, AidenChatsSegment.ALL)
                    AidenDemoRoute.Bots -> resetToTab(AidenAppTabV3.BOTS, shellChatsSegment)
                    AidenDemoRoute.Workspaces -> resetToTab(AidenAppTabV3.WORKSPACES, shellChatsSegment)
                    is AidenDemoRoute.Chat -> navigator.navigate(AidenNavigationStack.Root.push(AidenScreen.ChatDetail(route.chatId)))
                    is AidenDemoRoute.Bot -> navigator.navigate(AidenNavigationStack.Root.push(AidenScreen.BotChat(route.botId)))
                    is AidenDemoRoute.Artifacts -> navigator.navigate(AidenNavigationStack.Root.push(AidenScreen.WorkspaceArtifacts(route.workspaceId)))
                    AidenDemoRoute.Usage -> navigator.navigate(AidenNavigationStack.Root.push(AidenScreen.Usage))
                    AidenDemoRoute.Scheduled -> navigator.navigate(AidenNavigationStack.Root.push(AidenScreen.ScheduledTasks))
                    AidenDemoRoute.Search -> navigator.navigate(AidenNavigationStack.Root.push(AidenScreen.Search))
                    AidenDemoRoute.Machines -> navigator.navigate(AidenNavigationStack.Root.push(AidenScreen.Machines))
                    AidenDemoRoute.Settings -> navigator.navigate(AidenNavigationStack.Root.push(AidenScreen.Settings()))
                    AidenDemoRoute.Appearance -> navigator.navigate(AidenNavigationStack.Root.push(AidenScreen.Settings(AidenSettingsPage.APPEARANCE)))
                    AidenDemoRoute.Pairing -> navigator.navigate(AidenNavigationStack.Root.push(AidenScreen.PairDesktop))
                    AidenDemoRoute.LiveVoice -> navigator.navigate(
                        AidenNavigationStack.Root.push(AidenScreen.LiveVoice(autoStart = true))
                    )
                }
            }
            val botsViewModel: AidenBotsViewModel = viewModel(
                factory = AidenBotsViewModel.factory(coordinator)
            )
            // Revision 27: finished Bot routine runs are posted when the app comes to the
            // foreground (there is no push), and once a Mac that offers them connects.
            val serverInfo by coordinator.serverInfo.collectAsStateWithLifecycle()
            val routineNotifier = remember {
                AidenScheduledRunNotifier(
                    context = applicationContext,
                    preferencesProvider = { container.notificationPreferencesStore.preferences.value }
                )
            }
            val foregroundScope = rememberCoroutineScope()
            val pendingNewChat by newChatConsent.pending.collectAsStateWithLifecycle()
            val approvedNewChat by newChatConsent.approved.collectAsStateWithLifecycle()
            // An approval is never restored after Activity recreation or backgrounding.
            LifecycleEventEffect(Lifecycle.Event.ON_STOP) {
                newChatConsent.invalidate()
                container.onAppForegroundChanged(false)
            }

            fun retained(target: AidenNewChatLinkConsent.Target): Boolean =
                installationStore.installations.value.any { it.pairing == target.pairing }

            LaunchedEffect(approvedNewChat, connectionState, activeInstallationId, installations,
                workspaces, hasCompletedWorkspaceRefresh) {
                val target = approvedNewChat ?: return@LaunchedEffect
                if (!retained(target) || coordinator.activePairing != target.pairing) {
                    newChatConsent.invalidate()
                    return@LaunchedEffect
                }
                if (connectionState == AidenConnectionState.OFFLINE || connectionState == AidenConnectionState.NEEDS_PAIRING) {
                    newChatConsent.invalidate()
                    return@LaunchedEffect
                }
                if (connectionState == AidenConnectionState.CONNECTING || !hasCompletedWorkspaceRefresh) return@LaunchedEffect
                val client = coordinator.pairedClient(target.pairing) ?: return@LaunchedEffect
                fun authorized(): Boolean = retained(target) && coordinator.holdsReadAuthority(client, target.pairing.instanceId) &&
                    coordinator.activePairing == target.pairing && coordinator.connectionState.value == AidenConnectionState.CONNECTED &&
                    installationStore.activeInstallation?.hasNegotiatedAccess(AidenRemoteCapability.CHAT_WRITE) == true
                fun valid(): Boolean = authorized() &&
                    coordinator.workspaces.value.any { it.id == target.workspaceId } &&
                    !coordinator.archiveStore.isArchived(target.workspaceId, target.pairing.instanceId)
                // This scope is independent of list refreshes. perform consumes approval before I/O.
                foregroundScope.launch {
                    try {
                        // A chat started under Chats can land in a fresh hidden workspace of its own.
                        val startsUnderChats = coordinator.workspaces.value.any { it.id == target.workspaceId && it.noWorkspace }
                        // perform checks this before the create (the target is listed then). After a Chats
                        // create, the Mac may have replaced a released home, so the receipt is judged by
                        // the pairing and access alone and its own workspace is checked below.
                        val chat = newChatConsent.perform(target, { if (startsUnderChats) authorized() else valid() }) {
                            requireNotNull(client).createChat(target.workspaceId, noWorkspace = startsUnderChats)
                        } ?: return@launch
                        if (chat.isBotChat || (chat.workspaceId != target.workspaceId && !startsUnderChats)) return@launch
                        if (coordinator.workspaces.value.none { it.id == chat.workspaceId }) {
                            coordinator.refreshWorkspaces()?.join()
                            // The wait can outlive the pairing that made the chat; don't open it under another.
                            if (!(if (startsUnderChats) authorized() else valid()) ||
                                !AidenNoWorkspace.opensCreatedChat(startsUnderChats, target.workspaceId, chat.workspaceId,
                                    coordinator.workspaces.value)) return@launch
                        }
                        navigationStore.setSelectedArea(target.pairing.instanceId, AidenProductArea.WORKSPACES)
                        navigator.navigate(navigator.stack.resetTo(AidenScreen.ChatDetail(chat.id)))
                    } catch (cancelled: CancellationException) { throw cancelled }
                    catch (error: Exception) {
                        if (valid()) coordinator.presentError(
                            error.message?.takeIf { it.isNotBlank() }
                                ?: getString(R.string.shell_v3_error_create_chat_check_workspaces)
                        )
                    }
                }
            }
            LaunchedEffect(activeInstallationId, installations, connectionState) {
                val target = pendingNewChat ?: return@LaunchedEffect
                if (!retained(target) || coordinator.activePairing != target.origin || connectionState != AidenConnectionState.CONNECTED) {
                    newChatConsent.invalidate()
                }
            }
            LifecycleEventEffect(Lifecycle.Event.ON_START) {
                container.onAppForegroundChanged(true)
                foregroundScope.launch { routineNotifier.deliverBotRoutines(coordinator) }
            }
            LaunchedEffect(connectionState, serverInfo) {
                if (connectionState == sbtbiswas.AidenOnTheGo.features.remote.AidenConnectionState.CONNECTED) {
                    routineNotifier.deliverBotRoutines(coordinator)
                }
            }

            LaunchedEffect(
                pendingNavigationRequest.value,
                connectionState,
                activeInstallationId,
                installations,
                workspaces,
                hasCompletedWorkspaceRefresh
            ) {
                val request = pendingNavigationRequest.value ?: return@LaunchedEffect
                val requestedInstance = request.instanceId
                val destination = request.destination
                if (destination == AidenNavigationDestination.NewChat) {
                    // Keep the latest navigation pending through connection/workspace refresh.
                    // The request still owns no switch, creation or microphone authority.
                    val entry = externalNewChats.takeIfReady(
                        connectionState == AidenConnectionState.CONNECTED && hasCompletedWorkspaceRefresh
                    ) { candidate ->
                        candidate.origin != null && candidate.origin == coordinator.activePairing &&
                            candidate.target != null && installations.any { it.pairing == candidate.target }
                    }
                    if (entry == null) {
                        if (externalNewChats.waiting == null || connectionState == AidenConnectionState.NEEDS_PAIRING) {
                            externalNewChats.invalidate()
                            coordinator.presentError(getString(R.string.shell_v3_error_connect_paired_before_link))
                            clearPendingNavigation()
                        }
                        return@LaunchedEffect
                    }
                    val instanceId = entry.target?.instanceId
                    val installation = installations.firstOrNull { it.pairing == entry.target }
                    val catalog = container.intentCatalogStore?.load() ?: AidenIntentCatalogSnapshot()
                    val candidates = if (coordinator.activeInstanceId == instanceId) {
                        sbtbiswas.AidenOnTheGo.models.AidenNoWorkspace.grouped(workspaces)
                            .map { sbtbiswas.AidenOnTheGo.intents.AidenIntentWorkspaceRecord(it.id, instanceId.orEmpty(), it.name) }
                    } else catalog.workspaces.filter { it.instanceId == instanceId }
                    val available = candidates.filterNot { coordinator.archiveStore.isArchived(it.id, instanceId) }
                    // A chat's own hidden folder is listed under the Chats home, so match against that.
                    val selected = (request.workspaceId ?: instanceId?.let(navigationStore::selectedWorkspaceId))
                        ?.let { sbtbiswas.AidenOnTheGo.models.AidenNoWorkspace.groupId(it, workspaces) }
                    val workspace = available.firstOrNull { it.id == selected }
                        ?: if (request.workspaceId == null) available.firstOrNull() else null
                    clearPendingNavigation()
                    if (installation == null || workspace == null) {
                        coordinator.presentError(getString(R.string.shell_v3_error_choose_workspace_before_chat))
                    } else {
                        newChatConsent.propose(AidenNewChatLinkConsent.Target(installation.pairing, installation.name,
                            workspace.id, workspace.name, coordinator.activePairing,
                            originClient = coordinator.pairedClient(coordinator.activePairing)))
                    }
                    return@LaunchedEffect
                }
                val needsPairedComputer = destination is AidenNavigationDestination.LiveVoice ||
                    destination == AidenNavigationDestination.ScheduledTasks ||
                    destination == AidenNavigationDestination.Search ||
                    destination == AidenNavigationDestination.Machines
                if (needsPairedComputer && installations.isEmpty()) {
                    coordinator.presentError(getString(R.string.shell_v3_error_pair_computer_first))
                    clearPendingNavigation()
                    return@LaunchedEffect
                }
                if (requestedInstance != null && installations.none { it.id == requestedInstance }) {
                    coordinator.presentError(getString(R.string.shell_v3_error_installation_unpaired))
                    clearPendingNavigation()
                    return@LaunchedEffect
                }
                if (requestedInstance != null && activeInstallationId != requestedInstance) {
                    activateHost(requestedInstance)
                    navigator.navigate(AidenNavigationStack.Root)
                    return@LaunchedEffect
                }
                when (destination) {
                    AidenNavigationDestination.Inbox -> {
                        selectChatsSegment(AidenChatsSegment.INBOX)
                        navigator.navigate(AidenNavigationStack.Root)
                        clearPendingNavigation()
                        return@LaunchedEffect
                    }
                    AidenNavigationDestination.Bots -> {
                        selectShellTab(AidenAppTabV3.BOTS)
                        navigator.navigate(AidenNavigationStack.Root)
                        clearPendingNavigation()
                        return@LaunchedEffect
                    }
                    AidenNavigationDestination.Workspaces -> {
                        selectShellTab(AidenAppTabV3.WORKSPACES)
                        navigator.navigate(AidenNavigationStack.Root)
                        clearPendingNavigation()
                        return@LaunchedEffect
                    }
                    AidenNavigationDestination.CatchUp -> {
                        val first = unifiedInboxStore.startCatchUp()
                        if (first == null) {
                            selectChatsSegment(AidenChatsSegment.INBOX)
                            navigator.navigate(AidenNavigationStack.Root)
                        } else {
                            activateHost(first.instanceId)
                            selectChatsSegment(AidenChatsSegment.INBOX)
                            val screenToOpen: AidenScreen = if (first.isBot) {
                                AidenScreen.BotChat(first.botSummary?.id ?: first.id)
                            } else {
                                AidenScreen.ChatDetail(first.chatSummary?.id ?: first.id)
                            }
                            navigator.navigate(navigator.stack.resetTo(screenToOpen))
                        }
                        clearPendingNavigation()
                        return@LaunchedEffect
                    }
                    is AidenNavigationDestination.LiveVoice -> {
                        val targetInstanceId = requestedInstance ?: activeInstallationId ?: installations.firstOrNull()?.id
                        val targetInstallation = installations.firstOrNull { it.id == targetInstanceId }
                        if (targetInstallation == null ||
                            !targetInstallation.hasNegotiatedAccess(AidenRemoteCapability.LIVE_VOICE)
                        ) {
                            coordinator.presentError(getString(R.string.shell_v3_error_live_voice_unavailable))
                            clearPendingNavigation()
                            return@LaunchedEffect
                        }
                        navigator.navigate(
                            navigator.stack.resetTo(
                                AidenScreen.LiveVoice(
                                    instanceId = targetInstallation.id,
                                    chatId = destination.chatId,
                                    botId = destination.botId,
                                    autoStart = false
                                )
                            )
                        )
                        clearPendingNavigation()
                        return@LaunchedEffect
                    }
                    AidenNavigationDestination.ScheduledTasks -> {
                        navigator.navigate(navigator.stack.resetTo(AidenScreen.ScheduledTasks))
                        clearPendingNavigation()
                        return@LaunchedEffect
                    }
                    AidenNavigationDestination.Search -> {
                        navigator.navigate(navigator.stack.resetTo(AidenScreen.Search))
                        clearPendingNavigation()
                        return@LaunchedEffect
                    }
                    AidenNavigationDestination.Machines -> {
                        navigator.navigate(navigator.stack.resetTo(AidenScreen.Machines))
                        clearPendingNavigation()
                        return@LaunchedEffect
                    }
                    is AidenNavigationDestination.Chat,
                    is AidenNavigationDestination.BotChat,
                    AidenNavigationDestination.NewChat -> Unit
                    else -> {
                        clearPendingNavigation()
                        return@LaunchedEffect
                    }
                }
                // A chat this device has saved opens at once, without waiting for the Mac;
                // the detail rereads it as the connection comes up.
                val requestedChat = request.destination as? AidenNavigationDestination.Chat
                val cachedInstance = coordinator.activeInstanceId
                if (requestedChat != null && cachedInstance != null) {
                    val cached = kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.IO) {
                        chatCache.loadChat(cachedInstance, requestedChat.chatId)
                    }
                    if (cached != null && (cached.isBotChat || !coordinator.archiveStore.isArchived(cached.workspaceId, cachedInstance))) {
                        navigationStore.setSelectedArea(
                            cachedInstance,
                            if (cached.isBotChat) AidenProductArea.BOTS else AidenProductArea.WORKSPACES
                        )
                        navigator.navigate(navigator.stack.resetTo(AidenScreen.ChatDetail(cached.id, request.startsVoice)))
                        clearPendingNavigation()
                        return@LaunchedEffect
                    }
                }
                if (connectionState != sbtbiswas.AidenOnTheGo.features.remote.AidenConnectionState.CONNECTED) {
                    return@LaunchedEffect
                }

                when (val destination = request.destination) {
                    is AidenNavigationDestination.Chat -> {
                        val client = coordinator.client.value
                        if (client == null) {
                            coordinator.presentError(getString(R.string.shell_v3_error_connect_before_link))
                        } else {
                            try {
                                val chat = client.chat(destination.chatId)
                                if (
                                    !chat.isBotChat &&
                                    coordinator.archiveStore.isArchived(chat.workspaceId, coordinator.activeInstanceId)
                                ) {
                                    coordinator.presentError(getString(R.string.shell_v3_error_chat_workspace_archived))
                                    clearPendingNavigation()
                                    return@LaunchedEffect
                                }
                                navigationStore.setSelectedArea(
                                    coordinator.activeInstanceId.orEmpty(),
                                    if (chat.isBotChat) AidenProductArea.BOTS else AidenProductArea.WORKSPACES
                                )
                                navigator.navigate(navigator.stack.resetTo(AidenScreen.ChatDetail(chat.id, request.startsVoice)))
                            } catch (cancelled: CancellationException) {
                                throw cancelled
                            } catch (error: Exception) {
                                coordinator.presentError(
                                    error.message?.takeIf { it.isNotBlank() }
                                        ?: getString(R.string.shell_v3_error_chat_unavailable)
                                )
                            }
                        }
                    }
                    is AidenNavigationDestination.BotChat -> {
                        val client = coordinator.client.value
                        if (client == null) {
                            coordinator.presentError(getString(R.string.shell_v3_error_connect_before_link))
                        } else {
                            if (coordinator.supportsBotDurableSession()) {
                                navigationStore.setSelectedArea(
                                    coordinator.activeInstanceId.orEmpty(),
                                    AidenProductArea.BOTS
                                )
                                navigator.navigate(navigator.stack.resetTo(AidenScreen.BotChat(destination.botId)))
                            } else try {
                                val page = client.botConversations(botId = destination.botId)
                                when (val resolved = aidenResolvedBotDeepLink(destination.botId, page.conversations)) {
                                    is AidenBotDeepLinkResolution.OpenChat -> {
                                        val chat = client.chat(resolved.chatId)
                                        if (chat.botId != destination.botId) {
                                            coordinator.presentError(getString(R.string.shell_v3_error_bot_chat_unavailable))
                                        } else {
                                            navigationStore.setSelectedArea(
                                                coordinator.activeInstanceId.orEmpty(),
                                                AidenProductArea.BOTS
                                            )
                                            navigator.navigate(navigator.stack.resetTo(AidenScreen.ChatDetail(chat.id)))
                                        }
                                    }
                                    AidenBotDeepLinkResolution.ShowBot -> {
                                        // A link never creates a conversation; the profile offers that.
                                        val bot = client.bot(destination.botId)
                                        navigationStore.setSelectedArea(
                                            coordinator.activeInstanceId.orEmpty(),
                                            AidenProductArea.BOTS
                                        )
                                        navigator.navigate(navigator.stack.resetTo(AidenScreen.BotProfile(bot.id)))
                                    }
                                }
                            } catch (cancelled: CancellationException) {
                                throw cancelled
                            } catch (error: Exception) {
                                coordinator.presentError(
                                    error.message?.takeIf { it.isNotBlank() }
                                        ?: getString(R.string.shell_v3_error_bot_unavailable)
                                )
                            }
                        }
                    }
                    AidenNavigationDestination.NewChat -> Unit // Always handled by consent above.

                }
                clearPendingNavigation()
            }

            CompositionLocalProvider(
                LocalAidenAmbientActivity provides ambientActivity,
                LocalAidenAppScope provides container.applicationScope,
                LocalAidenHomeChatSendCache provides container.homeChatSendCache
            ) {
            AidenTheme(config = appearanceConfig) {
                val reduceMotion = aidenReduceMotion()
                SideEffect { currentReduceMotion = reduceMotion }
                Surface(
                    modifier = Modifier.fillMaxSize(),
                    color = Color.Transparent
                ) {
                    pendingNewChat?.let { target ->
                        AlertDialog(
                            onDismissRequest = { newChatConsent.invalidate() },
                            title = { Text(stringResource(R.string.shell_v3_new_chat_consent_title)) },
                            text = {
                                Text(
                                    stringResource(
                                        R.string.shell_v3_new_chat_consent_body,
                                        target.workspaceName,
                                        target.installationName
                                    )
                                )
                            },
                            confirmButton = {
                                TextButton(onClick = {
                                    val approved = newChatConsent.approve(target.id, { candidate ->
                                        retained(candidate) && coordinator.activePairing == candidate.origin &&
                                            candidate.originClient != null && coordinator.pairedClient(candidate.origin) === candidate.originClient &&
                                            coordinator.connectionState.value == AidenConnectionState.CONNECTED
                                    }) ?: return@TextButton
                                    if (installationStore.activeInstallationId.value != approved.pairing.instanceId) {
                                        installationStore.setActiveInstallation(approved.pairing.instanceId)
                                        navigator.navigate(AidenNavigationStack.Root)
                                    }
                                }) { Text(stringResource(R.string.shell_v3_new_chat_consent_confirm)) }
                            },
                            dismissButton = {
                                TextButton(onClick = { newChatConsent.invalidate() }) {
                                    Text(stringResource(R.string.action_cancel))
                                }
                            }
                        )
                    }
                    BackHandler(
                        enabled = shellVisible &&
                            !navigator.stack.canPop &&
                            !pushDrawerState.isRevealed &&
                            shellTab == AidenAppTabV3.CHATS &&
                            shellChatsSegment == AidenChatsSegment.ALL
                    ) {
                        selectChatsSegment(AidenChatsSegment.HOME)
                    }
                    AidenPushDrawerContainer(
                        state = pushDrawerState,
                        pushesContent = adaptiveLayout.layoutClass == AidenAdaptiveLayoutClass.COMPACT,
                        gesturesEnabled = pushDrawerState.isRevealed || shellVisible,
                        onOpenStart = { keyboardController?.hide() },
                        drawerContent = {
                            AidenDrawerContent(
                                selectedTab = selectedDrawerTab,
                                needsYouCount = inboxState.needsYouCount,
                                machines = drawerMachines,
                                onSelectTab = { tab -> selectShellArea(tab) },
                                onSearch = {
                                    closeDrawer()
                                    push(AidenScreen.Search)
                                },
                                onOpenScheduled = {
                                    closeDrawer()
                                    navigator.openFromShell(AidenScreen.ScheduledTasks)
                                },
                                onOpenUsage = {
                                    closeDrawer()
                                    navigator.openFromShell(AidenScreen.Usage)
                                },
                                onOpenMachine = { machine ->
                                    closeDrawer()
                                    activateHost(machine.instanceId)
                                    navigator.openFromShell(AidenScreen.MachineDetail(machine.instanceId))
                                },
                                onAddComputer = {
                                    closeDrawer()
                                    push(AidenScreen.PairDesktop)
                                },
                                onManageComputers = {
                                    closeDrawer()
                                    navigator.openFromShell(AidenScreen.Machines)
                                },
                                onOpenSettings = {
                                    closeDrawer()
                                    navigator.openFromShell(AidenScreen.Settings())
                                },
                                onOpenAppearance = {
                                    closeDrawer()
                                    navigator.openFromShell(AidenScreen.Settings(AidenSettingsPage.APPEARANCE))
                                },
                                usageEnabled = true,
                                recentChats = drawerRecents,
                                onOpenRecent = { item ->
                                    closeDrawer()
                                    when (val target = aidenShellRecentTarget(item)) {
                                        is AidenShellConversationTarget.Chat -> {
                                            activateHost(target.instanceId)
                                            navigator.openFromShell(AidenScreen.ChatDetail(target.chatId))
                                        }
                                        is AidenShellConversationTarget.Bot -> {
                                            activateHost(target.instanceId)
                                            navigator.openFromShell(AidenScreen.BotChat(target.botId))
                                        }
                                        is AidenShellConversationTarget.Workspace -> {
                                            activateHost(target.instanceId)
                                            navigationStore.setSelectedWorkspaceId(target.instanceId, target.workspaceId)
                                            navigator.openFromShell(AidenScreen.WorkspaceDetail(target.workspaceId))
                                        }
                                        null -> Unit
                                    }
                                },
                                onShowAllChats = {
                                    closeDrawer()
                                    selectChatsSegment(AidenChatsSegment.ALL)
                                    if (!shellVisible) {
                                        navigator.navigate(AidenNavigationStack.Root)
                                    }
                                },
                                onNewChat = {
                                    closeDrawer()
                                    if (drawerCreateChatInFlight) return@AidenDrawerContent
                                    val targetId = activeInstallationId
                                        ?: hostStates.firstOrNull { it.isOnline && !it.isRevoked }?.instanceId
                                        ?: installations.firstOrNull()?.id
                                    val installation = installations.firstOrNull { it.id == targetId }
                                    val host = hostStates.firstOrNull { it.instanceId == targetId }
                                    if (targetId == null || installation == null) {
                                        coordinator.presentError(getString(R.string.shell_v3_error_pair_computer_first))
                                        return@AidenDrawerContent
                                    }
                                    val hostName = aidenShellMachineDisplayName(installation, machinePreferences)
                                    if (host == null || !host.isOnline || host.isRevoked) {
                                        coordinator.presentError(getString(R.string.shell_v3_error_connect_before_chat, hostName))
                                        return@AidenDrawerContent
                                    }
                                    if (!installation.hasNegotiatedAccess(AidenRemoteCapability.CHAT_WRITE)) {
                                        coordinator.presentError(getString(R.string.shell_v3_error_approve_chat_access, hostName))
                                        return@AidenDrawerContent
                                    }
                                    val client = hostRegistry.connection(targetId)?.client
                                        ?: coordinator.client.value?.takeIf { coordinator.activeInstanceId == targetId }
                                    if (client == null) {
                                        coordinator.presentError(getString(R.string.shell_v3_error_connect_before_chat, hostName))
                                        return@AidenDrawerContent
                                    }
                                    val archived = coordinator.archiveStore.workspaceIDsByInstance.value[targetId].orEmpty()
                                    val workspace = host.workspaces.let { list ->
                                        val savedId = navigationStore.selectedWorkspaceId(targetId)
                                        list.firstOrNull { it.id == savedId && it.id !in archived }
                                            ?: AidenNoWorkspace.home(list)?.takeIf { it.id !in archived }
                                            ?: AidenNoWorkspace.unarchived(list, archived).firstOrNull()
                                    }
                                    if (workspace == null) {
                                        coordinator.presentError(getString(R.string.shell_v3_error_no_available_workspace, hostName))
                                        return@AidenDrawerContent
                                    }
                                    val expectedPairing = installation.pairing
                                    drawerCreateChatInFlight = true
                                    shellScope.launch {
                                        try {
                                            val chat = client.createChat(workspace.id, noWorkspace = workspace.noWorkspace)
                                            if (installationStore.installations.value.none { it.pairing == expectedPairing }) {
                                                return@launch
                                            }
                                            activateHost(targetId)
                                            navigationStore.setSelectedWorkspaceId(targetId, chat.workspaceId)
                                            hostRegistry.refresh(targetId)
                                            navigator.openFromShell(AidenScreen.ChatDetail(chat.id))
                                        } catch (cancelled: CancellationException) {
                                            throw cancelled
                                        } catch (error: Exception) {
                                            coordinator.presentError(
                                                error.message?.takeIf { it.isNotBlank() }
                                                    ?: getString(R.string.shell_v3_error_create_chat, hostName)
                                            )
                                        } finally {
                                            drawerCreateChatInFlight = false
                                        }
                                    }
                                },
                                onOpenComputersSheet = {
                                    closeDrawer()
                                    navigator.openFromShell(AidenScreen.Machines)
                                },
                                pinnedItems = drawerPinRows,
                                onOpenPin = { item ->
                                    closeDrawer()
                                    activateHost(item.pin.instanceId)
                                    when (item.pin.kind) {
                                        AidenDrawerPinKind.BOT ->
                                            navigator.openFromShell(AidenScreen.BotChat(item.pin.objectId))
                                        AidenDrawerPinKind.WORKSPACE -> {
                                            navigationStore.setSelectedWorkspaceId(item.pin.instanceId, item.pin.objectId)
                                            navigator.openFromShell(AidenScreen.WorkspaceDetail(item.pin.objectId))
                                        }
                                    }
                                },
                                onUnpin = { pin ->
                                    shellScope.launch { drawerPinsStore.unpin(pin) }
                                },
                                isLoadingRecents = drawerRecents.isEmpty() &&
                                    hostStates.any { it.connectionState == AidenConnectionState.CONNECTING },
                                coordinator = coordinator
                            )
                        }
                    ) {
                        Row(Modifier.fillMaxSize()) {
                            if (adaptiveLayout.usesNavigationRail) {
                                AidenNavigationRail(
                                    selectedTab = selectedRailTab,
                                    onSelectTab = { tab ->
                                        selectShellArea(
                                            when (tab) {
                                                AidenNavigationTab.CHATS -> AidenAppTabV3.CHATS
                                                AidenNavigationTab.INBOX -> AidenAppTabV3.INBOX
                                                AidenNavigationTab.BOTS -> AidenAppTabV3.BOTS
                                                AidenNavigationTab.WORKSPACES -> AidenAppTabV3.WORKSPACES
                                            }
                                        )
                                    },
                                    onSearch = { push(AidenScreen.Search) },
                                    onSettings = { navigator.openFromShell(AidenScreen.Settings()) },
                                    onMachines = { navigator.openFromShell(AidenScreen.Machines) },
                                    adaptiveLayout = adaptiveLayout,
                                    needsYouCount = inboxState.needsYouCount
                                )
                            }
                            AidenNavigationHost(
                                navigator = navigator,
                                reduceMotion = reduceMotion,
                                backEnabled = !pushDrawerState.isRevealed,
                                modifier = Modifier.weight(1f).fillMaxHeight()
                            ) { screen ->
                        when (screen) {
                            is AidenScreen.ProductShell -> {
                                ContentView(
                                    coordinator = coordinator,
                                    navigationStore = navigationStore,
                                    installationStore = installationStore,
                                    chatCache = chatCache,
                                    botsViewModel = botsViewModel,
                                    onNavigateToChat = { chatId -> navigator.openFromShell(AidenScreen.ChatDetail(chatId)) },
                                    onNavigateToChatWithVoice = { chatId, startsVoice ->
                                        navigator.openFromShell(AidenScreen.ChatDetail(chatId, startsVoice))
                                    },
                                    onOpenDrawer = { openDrawer() },
                                    onNavigateToBotProfile = { botId -> navigator.openFromShell(AidenScreen.BotProfile(botId)) },
                                    onNavigateToBotChat = { botId -> navigator.openFromShell(AidenScreen.BotChat(botId)) },
                                    onNavigateToBotEditor = { botId -> push(AidenScreen.BotEditor(botId)) },
                                    onNavigateToWorkspaceFiles = { wsId -> navigator.openFromShell(AidenScreen.WorkspaceFiles(wsId)) },
                                    onNavigateToWorkspaceArtifacts = { wsId -> navigator.openFromShell(AidenScreen.WorkspaceArtifacts(wsId)) },
                                    onNavigateToWorkspaceGit = { wsId -> navigator.openFromShell(AidenScreen.WorkspaceGit(wsId)) },
                                    onOpenUsage = { navigator.openFromShell(AidenScreen.Usage) },
                                    onOpenSettings = { navigator.openFromShell(AidenScreen.Settings()) },
                                    onOpenInstallations = { navigator.openFromShell(AidenScreen.Installations) },
                                    onNavigateToBotMemory = { botId -> navigator.openFromShell(AidenScreen.BotMemory(botId)) },
                                    onPairDesktop = { push(AidenScreen.PairDesktop) },
                                    hostRegistry = hostRegistry,
                                    machinePreferencesStore = machinePreferencesStore,
                                    drawerPinsStore = drawerPinsStore,
                                    unifiedInboxStore = unifiedInboxStore,
                                    navigationV3Store = navigationV3Store,
                                    onOpenSearch = { push(AidenScreen.Search) },
                                    onOpenMachines = { navigator.openFromShell(AidenScreen.Machines) },
                                    onOpenMachine = { instanceId ->
                                        activateHost(instanceId)
                                        navigator.openFromShell(AidenScreen.MachineDetail(instanceId))
                                    },
                                    onOpenScheduledTasks = { navigator.openFromShell(AidenScreen.ScheduledTasks) },
                                    onOpenAppearance = { navigator.openFromShell(AidenScreen.Settings(AidenSettingsPage.APPEARANCE)) },
                                    onStartLiveVoice = { instanceId, chatId, botId ->
                                        push(
                                            AidenScreen.LiveVoice(
                                                instanceId = instanceId ?: activeInstallationId,
                                                chatId = chatId,
                                                botId = botId,
                                                autoStart = true
                                            )
                                        )
                                    },
                                    onNavigateToWorkspace = { wsId -> navigator.openFromShell(AidenScreen.WorkspaceDetail(wsId)) },
                                    shellTab = shellTab,
                                    onShellTabChange = { tab -> selectShellTab(tab) },
                                    chatsSegment = shellChatsSegment,
                                    onChatsSegmentChange = { segment -> selectChatsSegment(segment) }
                                )
                            }
                            is AidenScreen.ChatDetail -> {
                                val catchUpEntry = inboxState.catchUpCurrent
                                val inCatchUp = catchUpEntry != null &&
                                    !catchUpEntry.isBot &&
                                    catchUpEntry.id == screen.chatId &&
                                    catchUpEntry.instanceId == activeInstallationId
                                val openCatchUpEntry: (sbtbiswas.AidenOnTheGo.models.AidenUnifiedInboxEntry?) -> Unit = { next ->
                                    if (next == null) {
                                        navigator.navigate(navigator.stack.resetTo(AidenScreen.CatchUpFinished))
                                    } else {
                                        activateHost(next.instanceId)
                                        val dest: AidenScreen = if (next.isBot) {
                                            AidenScreen.BotChat(next.botSummary?.id ?: next.id)
                                        } else {
                                            AidenScreen.ChatDetail(next.chatSummary?.id ?: next.id)
                                        }
                                        navigator.navigate(navigator.stack.resetTo(dest))
                                    }
                                }
                                val activeHostChats = hostStates
                                    .firstOrNull { it.instanceId == activeInstallationId }
                                    ?.chats
                                    .orEmpty()
                                val summaryWorkspaceId = activeHostChats
                                    .firstOrNull { it.id == screen.chatId }
                                    ?.workspaceId
                                val cachedWorkspaceId by produceState<String?>(
                                    initialValue = null,
                                    screen.chatId,
                                    activeInstallationId
                                ) {
                                    val instanceId = activeInstallationId
                                    value = if (summaryWorkspaceId != null || instanceId == null) {
                                        null
                                    } else {
                                        kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.IO) {
                                            chatCache.loadChat(instanceId, screen.chatId)?.workspaceId
                                        }
                                    }
                                }
                                val chatWorkspaceId = summaryWorkspaceId ?: cachedWorkspaceId
                                val chatWorkspace = remember(workspaces, hostStates, activeInstallationId, chatWorkspaceId) {
                                    chatWorkspaceId?.let { id ->
                                        workspaces.firstOrNull { it.id == id }
                                            ?: hostStates.firstOrNull { it.instanceId == activeInstallationId }
                                                ?.workspaces
                                                ?.firstOrNull { it.id == id }
                                    }
                                }
                                val filesWorkspaceId = chatWorkspaceId?.takeIf { id ->
                                    if (chatWorkspace != null) {
                                        !chatWorkspace.noWorkspace && chatWorkspace.hasFolder
                                    } else {
                                        id != "default"
                                    }
                                }
                                AidenChatDetailScreen(
                                    chatId = screen.chatId,
                                    coordinator = coordinator,
                                    chatCache = chatCache,
                                    draftStore = draftStore,
                                    voiceInputStore = voiceInputStore,
                                    liveNotificationManager = liveNotificationManager,
                                    networkAvailability = networkAvailability,
                                    startVoiceOnOpen = screen.startsVoice,
                                    onNavigateToChat = { chatId -> push(AidenScreen.ChatDetail(chatId)) },
                                    onNavigateToBotProfile = { botId -> push(AidenScreen.BotProfile(botId)) },
                                    botDeleter = AidenRemoteBotDeleter,
                                    onNavigateToGit = { workspaceId, opensCommit ->
                                        push(AidenScreen.WorkspaceGit(workspaceId, opensCommit))
                                    },
                                    onNavigateBack = {
                                        if (inCatchUp) {
                                            unifiedInboxStore.finishCatchUp()
                                            unifiedInboxStore.dismissCatchUpEnding()
                                        }
                                        navigator.back()
                                    },
                                    catchUpRemaining = if (inCatchUp) inboxState.catchUpRemainingCount else null,
                                    onCatchUpNext = if (inCatchUp) {
                                        { openCatchUpEntry(unifiedInboxStore.advanceCatchUp()) }
                                    } else null,
                                    onCatchUpExit = if (inCatchUp) {
                                        {
                                            unifiedInboxStore.finishCatchUp()
                                            unifiedInboxStore.dismissCatchUpEnding()
                                            navigator.navigate(AidenNavigationStack.Root)
                                        }
                                    } else null,
                                    onStartLiveVoice = {
                                        push(
                                            AidenScreen.LiveVoice(
                                                instanceId = activeInstallationId,
                                                chatId = screen.chatId,
                                                autoStart = true
                                            )
                                        )
                                    },
                                    onOpenWorkspaceFiles = filesWorkspaceId?.let { wsId ->
                                        { push(AidenScreen.WorkspaceFiles(wsId)) }
                                    }
                                )
                            }
                            is AidenScreen.BotChat -> {
                                val catchUpEntry = inboxState.catchUpCurrent
                                val inCatchUp = catchUpEntry != null &&
                                    catchUpEntry.isBot &&
                                    (catchUpEntry.botSummary?.id ?: catchUpEntry.id) == screen.botId &&
                                    catchUpEntry.instanceId == activeInstallationId
                                val openCatchUpEntry: (sbtbiswas.AidenOnTheGo.models.AidenUnifiedInboxEntry?) -> Unit = { next ->
                                    if (next == null) {
                                        navigator.navigate(navigator.stack.resetTo(AidenScreen.CatchUpFinished))
                                    } else {
                                        activateHost(next.instanceId)
                                        val dest: AidenScreen = if (next.isBot) {
                                            AidenScreen.BotChat(next.botSummary?.id ?: next.id)
                                        } else {
                                            AidenScreen.ChatDetail(next.chatSummary?.id ?: next.id)
                                        }
                                        navigator.navigate(navigator.stack.resetTo(dest))
                                    }
                                }
                                AidenBotChatRoute(
                                    botId = screen.botId,
                                    coordinator = coordinator,
                                    chatCache = chatCache,
                                    draftStore = draftStore,
                                    voiceInputStore = voiceInputStore,
                                    liveNotificationManager = liveNotificationManager,
                                    networkAvailability = networkAvailability,
                                    onNavigateToChat = { chatId -> push(AidenScreen.ChatDetail(chatId)) },
                                    onNavigateToBotProfile = { botId -> push(AidenScreen.BotProfile(botId)) },
                                    onNavigateBack = {
                                        if (inCatchUp) {
                                            unifiedInboxStore.finishCatchUp()
                                            unifiedInboxStore.dismissCatchUpEnding()
                                        }
                                        botsViewModel.loadBots(force = true)
                                        navigator.back()
                                    },
                                    // A deleted Bot's profile may sit below its chat: return to the list.
                                    onBotDeleted = {
                                        botsViewModel.loadBots(force = true)
                                        navigator.navigate(AidenNavigationStack.Root)
                                    },
                                    onNavigateToBotMemory = { botId -> push(AidenScreen.BotMemory(botId)) },
                                    onOpenPeerExchange = { id -> push(AidenScreen.BotPeers(screen.botId,id)) },
                                    catchUpRemaining = if (inCatchUp) inboxState.catchUpRemainingCount else null,
                                    onCatchUpNext = if (inCatchUp) {
                                        { openCatchUpEntry(unifiedInboxStore.advanceCatchUp()) }
                                    } else null,
                                    onCatchUpExit = if (inCatchUp) {
                                        {
                                            unifiedInboxStore.finishCatchUp()
                                            unifiedInboxStore.dismissCatchUpEnding()
                                            navigator.navigate(AidenNavigationStack.Root)
                                        }
                                    } else null,
                                    onStartLiveVoice = {
                                        push(
                                            AidenScreen.LiveVoice(
                                                instanceId = activeInstallationId,
                                                botId = screen.botId,
                                                autoStart = true
                                            )
                                        )
                                    }
                                )
                            }
                            is AidenScreen.BotPeers -> {
                                AidenBotPeersScreen(screen.botId,coordinator,navigator::back,screen.exchangeId)
                            }
                            is AidenScreen.BotRoutineModels -> {
                                AidenBotRoutineModelsScreen(screen.botId,coordinator,navigator::back)
                            }
                            is AidenScreen.BotOpenWork -> {
                                AidenBotOpenWorkScreen(screen.botId,coordinator,navigator::back,
                                    onOpenBotChat = { push(AidenScreen.BotChat(screen.botId)) },
                                    onOpenPeerExchange = { id -> push(AidenScreen.BotPeers(screen.botId,id)) })
                            }
                            is AidenScreen.BotWatches -> {
                                AidenBotWatchesScreen(screen.botId, coordinator, navigator::back,
                                    onOpenBotChat = { push(AidenScreen.BotChat(screen.botId)) })
                            }
                            is AidenScreen.BotAllowed -> {
                                sbtbiswas.AidenOnTheGo.features.bots.AidenBotAllowedScreen(screen.botId, coordinator, navigator::back)
                            }
                            is AidenScreen.BotMemory -> {
                                AidenBotMemoryScreen(
                                    botId = screen.botId,
                                    coordinator = coordinator,
                                    onNavigateBack = navigator::back
                                )
                            }
                            is AidenScreen.BotProfile -> {
                                val activeInstallation = installations.firstOrNull { it.id == activeInstallationId }
                                val activeHostState = hostStates.firstOrNull { it.instanceId == activeInstallationId }
                                val canOfferVoice = aidenCanOfferLiveVoice(
                                    installation = activeInstallation,
                                    server = activeHostState?.serverInfo ?: serverInfo,
                                    isOnline = activeHostState?.isOnline == true ||
                                        connectionState == AidenConnectionState.CONNECTED
                                )
                                AidenBotProfileScreen(
                                    botId = screen.botId,
                                    coordinator = coordinator,
                                    onNavigateBack = navigator::back,
                                    onNavigateToChat = { chatId -> push(AidenScreen.ChatDetail(chatId)) },
                                    onNavigateToEditBot = { botId -> push(AidenScreen.BotEditor(botId)) },
                                    onNavigateToMemory = { botId -> push(AidenScreen.BotMemory(botId)) },
                                    onNavigateToWatches = { botId -> push(AidenScreen.BotWatches(botId)) },
                                    onNavigateToPeers = { botId -> push(AidenScreen.BotPeers(botId)) },
                                    onNavigateToRoutineModels = { botId -> push(AidenScreen.BotRoutineModels(botId)) },
                                    onNavigateToOpenWork = { botId -> push(AidenScreen.BotOpenWork(botId)) },

                                    onNavigateToAllowed = { botId -> push(AidenScreen.BotAllowed(botId)) },
                                    onBotMutated = { botsViewModel.loadBots(force = true) },
                                    botDeleter = AidenRemoteBotDeleter,
                                    onBotDeleted = {
                                        botsViewModel.loadBots(force = true)
                                        navigator.navigate(AidenNavigationStack.Root)
                                    },
                                    onOpenChat = { push(AidenScreen.BotChat(screen.botId)) },
                                    onStartVoice = if (canOfferVoice) {
                                        {
                                            push(
                                                AidenScreen.LiveVoice(
                                                    instanceId = activeInstallationId,
                                                    botId = screen.botId,
                                                    autoStart = true
                                                )
                                            )
                                        }
                                    } else {
                                        null
                                    }
                                )
                            }
                            is AidenScreen.BotEditor -> {
                                val hatchMachines = remember(installations, hostStates, machinePreferences) {
                                    installations.map { inst ->
                                        val state = hostStates.firstOrNull { it.instanceId == inst.id }
                                        val online = state?.isOnline == true
                                        val availability = AidenBotsAvailability.resolve(inst)
                                        val detail = when {
                                            state?.isRevoked == true ->
                                                getString(R.string.host_registry_status_revoked)
                                            !online ->
                                                getString(R.string.host_registry_status_offline)
                                            !availability.canWrite ->
                                                availability.reason?.let { getString(it.titleRes) }
                                            else -> null
                                        }
                                        AidenBotHatchMachineOption(
                                            id = inst.id,
                                            name = aidenShellMachineDisplayName(inst, machinePreferences),
                                            detail = detail,
                                            isOffline = !online,
                                            canStart = availability.canWrite && online
                                        )
                                    }
                                }
                                AidenBotEditorScreen(
                                    botId = screen.botId,
                                    coordinator = coordinator,
                                    onNavigateBack = navigator::back,
                                    onBotSaved = { botId ->
                                        botsViewModel.loadBots(force = true)
                                        activeInstallationId?.let { hostRegistry.refresh(it) }
                                        // Creating a Bot opens its chat; saving instructions returns to the profile.
                                        navigator.navigate(
                                            if (screen.botId == null) navigator.stack.completeBotCreate(botId)
                                            else navigator.stack.completeBotEdit(botId)
                                        )
                                    },
                                    machines = hatchMachines,
                                    selectedMachineId = activeInstallationId,
                                    onSelectMachine = { id -> activateHost(id) }
                                )
                            }
                            is AidenScreen.WorkspaceDetail -> {
                                val workspace = remember(
                                    workspaces,
                                    hostStates,
                                    activeInstallationId,
                                    coordinator.activeInstanceId,
                                    screen.workspaceId
                                ) {
                                    aidenResolveActiveHostWorkspace(
                                        workspaceId = screen.workspaceId,
                                        activeInstallationId = activeInstallationId,
                                        coordinatorActiveInstanceId = coordinator.activeInstanceId,
                                        coordinatorWorkspaces = workspaces,
                                        hostStates = hostStates
                                    )
                                }
                                if (workspace == null) {
                                    AidenWorkspaceUnavailableScreen(onNavigateBack = navigator::back)
                                } else {
                                    val activeHostChats = hostStates
                                        .firstOrNull { it.instanceId == activeInstallationId }
                                        ?.chats
                                        .orEmpty()
                                    val chatRowStates = remember(activeHostChats, screen.workspaceId) {
                                        aidenWorkspaceChatRowStates(activeHostChats, screen.workspaceId)
                                    }
                                    AidenWorkspaceDetailScreen(
                                        workspace = workspace,
                                        coordinator = coordinator,
                                        onNavigateBack = navigator::back,
                                        onOpenChat = { chatId -> push(AidenScreen.ChatDetail(chatId)) },
                                        onOpenFiles = { wsId -> push(AidenScreen.WorkspaceFiles(wsId)) },
                                        onOpenGit = { wsId -> push(AidenScreen.WorkspaceGit(wsId)) },
                                        onOpenArtifacts = { wsId -> push(AidenScreen.WorkspaceArtifacts(wsId)) },
                                        chatRowStates = chatRowStates,
                                        onChatUpdated = { activeInstallationId?.let { hostRegistry.refresh(it) } },
                                        onChatRemoved = { activeInstallationId?.let { hostRegistry.refresh(it) } },
                                        onWorkspaceRemoved = {
                                            activeInstallationId?.let { hostRegistry.refresh(it) }
                                            navigator.back()
                                        }
                                    )
                                }
                            }
                            is AidenScreen.WorkspaceFiles -> {
                                AidenWorkspaceEnvironmentScreen(
                                    workspaceId = screen.workspaceId,
                                    coordinator = coordinator,
                                    onNavigateBack = navigator::back
                                )
                            }
                            is AidenScreen.WorkspaceArtifacts -> {
                                AidenWorkspaceArtifactsScreen(
                                    workspaceId = screen.workspaceId,
                                    coordinator = coordinator,
                                    onNavigateBack = navigator::back
                                )
                            }
                            is AidenScreen.WorkspaceGit -> {
                                AidenGitScreen(
                                    workspaceId = screen.workspaceId,
                                    opensCommitWhenReady = screen.opensCommit,
                                    coordinator = coordinator,
                                    onNavigateBack = navigator::back
                                )
                            }
                            AidenScreen.Usage -> {
                                AidenUsageScreen(
                                    coordinator = coordinator,
                                    onNavigateBack = navigator::back,
                                    hostRegistry = hostRegistry
                                )
                            }
                            is AidenScreen.Settings -> {
                                if (screen.page == AidenSettingsPage.ROOT) {
                                    val active = installations.firstOrNull { it.id == activeInstallationId }
                                    val approvalsAvailable = active?.let {
                                        it.hasNegotiatedAccess(AidenRemoteCapability.APPROVALS_SETTINGS) &&
                                            it.hasNegotiatedAccess(AidenRemoteCapability.APPROVAL_RESPOND)
                                    } == true
                                    val settingsMachines = remember(installations, machinePreferences) {
                                        installations.map { inst ->
                                            AidenSettingsComputerOption(
                                                id = inst.id,
                                                name = aidenShellMachineDisplayName(inst, machinePreferences)
                                            )
                                        }
                                    }
                                    val defaultComputerId = machinePreferences.defaultRunOnInstanceId
                                        ?.takeIf { id -> installations.any { it.id == id } }
                                        ?: activeInstallationId
                                    AidenSettingsScreen(
                                        store = settingsStore,
                                        voiceInputStore = voiceInputStore,
                                        connectedDesktopName = active?.let {
                                            aidenShellMachineDisplayName(it, machinePreferences)
                                        },
                                        approvalSettings = container.approvalSettings.takeIf { approvalsAvailable },
                                        coordinator = coordinator,
                                        onNavigate = { page -> push(AidenScreen.Settings(page)) },
                                        onOpenInstallations = { push(AidenScreen.Installations) },
                                        onNavigateBack = navigator::back,
                                        machines = settingsMachines,
                                        defaultComputerId = defaultComputerId,
                                        onSelectDefaultComputer = { id ->
                                            machinePreferencesStore.setDefaultRunOn(id)
                                            activateHost(id)
                                        }
                                    )
                                } else {
                                    AidenSettingsDestination(
                                        page = screen.page,
                                        settingsStore = settingsStore,
                                        approvalSettings = container.approvalSettings,
                                        memorySettingsController = container.memorySettings,
                                        appearanceStore = appearanceStore,
                                        voiceInputStore = voiceInputStore,
                                        installationStore = installationStore,
                                        coordinator = coordinator,
                                        onNavigate = { page -> push(AidenScreen.Settings(page)) },
                                        onOpenInstallations = { push(AidenScreen.Installations) },
                                        onNavigateBack = navigator::back,
                                        notificationPreferencesStore = container.notificationPreferencesStore
                                    )
                                }
                            }
                            AidenScreen.Installations -> {
                                AidenInstallationsScreen(
                                    coordinator = coordinator,
                                    installationStore = installationStore,
                                    onPairDesktop = { push(AidenScreen.PairDesktop) },
                                    onNavigateBack = navigator::back
                                )
                            }
                            AidenScreen.Search -> {
                                val searchBotAvatars = remember(hostStates) {
                                    buildMap {
                                        hostStates.forEach { state ->
                                            state.bots.forEach { bot ->
                                                put("${state.instanceId}:${bot.id}", bot.avatar)
                                            }
                                        }
                                    }
                                }
                                AidenSearchScreen(
                                    index = aidenShellSearchIndex(hostStates, machinePreferences),
                                    recentSearchesStore = container.recentSearchesStore,
                                    onOpenResult = { result ->
                                        activateHost(result.instanceId)
                                        val destination = when (result) {
                                            is AidenSearchResult.ChatResult -> AidenScreen.ChatDetail(result.chatId)
                                            is AidenSearchResult.BotResult -> AidenScreen.BotChat(result.botId)
                                            is AidenSearchResult.WorkspaceResult ->
                                                AidenScreen.WorkspaceDetail(result.workspaceId)
                                            is AidenSearchResult.MachineResult ->
                                                AidenScreen.MachineDetail(result.instanceId)
                                        }
                                        navigator.navigate(navigator.stack.resetTo(destination))
                                    },
                                    onBack = navigator::back,
                                    botAvatars = searchBotAvatars,
                                    coordinator = coordinator
                                )
                            }
                            is AidenScreen.LiveVoice -> {
                                AidenLiveVoiceRoute(
                                    instanceId = screen.instanceId,
                                    chatId = screen.chatId,
                                    botId = screen.botId,
                                    autoStart = screen.autoStart,
                                    coordinator = coordinator,
                                    hostRegistry = hostRegistry,
                                    demoSession = demoSession,
                                    onNavigateBack = navigator::back
                                )
                            }
                            AidenScreen.Machines -> {
                                AidenMachinesScreen(
                                    coordinator = coordinator,
                                    preferences = machinePreferencesStore,
                                    hostRegistry = hostRegistry,
                                    onNavigateBack = navigator::back,
                                    onAddComputer = { push(AidenScreen.PairDesktop) },
                                    onOpenMachine = { instanceId ->
                                        activateHost(instanceId)
                                        push(AidenScreen.MachineDetail(instanceId))
                                    },
                                    onOpenUsage = { instanceId ->
                                        activateHost(instanceId)
                                        navigator.openFromShell(AidenScreen.Usage)
                                    },
                                    onOpenScheduledTasks = { instanceId ->
                                        activateHost(instanceId)
                                        navigator.openFromShell(AidenScreen.ScheduledTasks)
                                    },
                                    onPairAgain = { _ -> push(AidenScreen.PairDesktop) }
                                )
                            }
                            is AidenScreen.MachineDetail -> {
                                AidenMachineDetailScreen(
                                    instanceId = screen.instanceId,
                                    coordinator = coordinator,
                                    preferences = machinePreferencesStore,
                                    hostRegistry = hostRegistry,
                                    onNavigateBack = navigator::back,
                                    onOpenUsage = {
                                        activateHost(screen.instanceId)
                                        navigator.openFromShell(AidenScreen.Usage)
                                    },
                                    onOpenScheduledTasks = {
                                        activateHost(screen.instanceId)
                                        navigator.openFromShell(AidenScreen.ScheduledTasks)
                                    },
                                    onPairAgain = { push(AidenScreen.PairDesktop) },
                                    onRemoved = navigator::back
                                )
                            }
                            AidenScreen.ScheduledTasks -> {
                                val pendingRunKeys = remember(activeInstallationId) {
                                    AidenScheduledRunIdempotencyKeys()
                                }
                                val scheduledMachines = remember(installations, hostStates, machinePreferences) {
                                    installations.map { inst ->
                                        val state = hostStates.firstOrNull { it.instanceId == inst.id }
                                        AidenScheduledMachineOption(
                                            id = inst.id,
                                            name = aidenShellMachineDisplayName(inst, machinePreferences),
                                            isOffline = state?.isOnline != true
                                        )
                                    }
                                }
                                AidenScheduledTasksScreen(
                                    coordinator = coordinator,
                                    pendingRunKeys = pendingRunKeys,
                                    onNavigateBack = navigator::back,
                                    onAskAiden = { prompt ->
                                        if (scheduledAskAidenInFlight || container.scheduledAskAidenCache.isInFlight.value) {
                                            return@AidenScheduledTasksScreen
                                        }
                                        val targetId = activeInstallationId
                                            ?: hostStates.firstOrNull { it.isOnline && !it.isRevoked }?.instanceId
                                            ?: installations.firstOrNull()?.id
                                        val installation = installations.firstOrNull { it.id == targetId }
                                        val host = hostStates.firstOrNull { it.instanceId == targetId }
                                        if (targetId == null || installation == null) {
                                            coordinator.presentError(getString(R.string.shell_v3_error_pair_computer_first))
                                            return@AidenScheduledTasksScreen
                                        }
                                        val hostName = aidenShellMachineDisplayName(installation, machinePreferences)
                                        if (host == null || !host.isOnline || host.isRevoked) {
                                            coordinator.presentError(getString(R.string.shell_v3_error_connect_before_chat, hostName))
                                            return@AidenScheduledTasksScreen
                                        }
                                        if (!installation.hasNegotiatedAccess(AidenRemoteCapability.CHAT_WRITE)) {
                                            coordinator.presentError(getString(R.string.shell_v3_error_approve_chat_access, hostName))
                                            return@AidenScheduledTasksScreen
                                        }
                                        val client = hostRegistry.connection(targetId)?.client
                                            ?: coordinator.client.value?.takeIf { coordinator.activeInstanceId == targetId }
                                        if (client == null) {
                                            coordinator.presentError(getString(R.string.shell_v3_error_connect_before_chat, hostName))
                                            return@AidenScheduledTasksScreen
                                        }
                                        val archived = coordinator.archiveStore.workspaceIDsByInstance.value[targetId].orEmpty()
                                        val hostWorkspaces = host.workspaces.ifEmpty {
                                            if (coordinator.activeInstanceId == targetId) workspaces else emptyList()
                                        }
                                        val workspace = AidenNoWorkspace.home(hostWorkspaces)
                                            ?.takeIf { it.id !in archived }
                                            ?: AidenNoWorkspace.unarchived(hostWorkspaces, archived).firstOrNull()
                                        if (workspace == null) {
                                            coordinator.presentError(getString(R.string.shell_v3_error_no_available_workspace, hostName))
                                            return@AidenScheduledTasksScreen
                                        }
                                        val expectedPairing = installation.pairing
                                        val trimmedPrompt = prompt?.trim().orEmpty()
                                        scheduledAskAidenInFlight = true
                                        container.applicationScope.launch {
                                            try {
                                                val started = container.scheduledAskAidenCache.send(
                                                    draftText = trimmedPrompt,
                                                    instanceId = targetId,
                                                    workspaceId = workspace.id,
                                                    createChat = { createKey ->
                                                        val created = client.createChat(
                                                            workspace.id,
                                                            noWorkspace = workspace.noWorkspace,
                                                            idempotencyKey = createKey
                                                        )
                                                        AidenStartedChatResult(
                                                            chatId = created.id,
                                                            workspaceId = created.workspaceId
                                                        )
                                                    },
                                                    startTurn = if (trimmedPrompt.isNotEmpty()) {
                                                        { chatId, turnKey ->
                                                            client.startTurn(
                                                                chatId,
                                                                AidenTurnStart(text = trimmedPrompt),
                                                                idempotencyKey = turnKey
                                                            )
                                                        }
                                                    } else {
                                                        null
                                                    }
                                                )
                                                if (installationStore.installations.value.none { it.pairing == expectedPairing }) {
                                                    return@launch
                                                }
                                                activateHost(targetId)
                                                navigationStore.setSelectedWorkspaceId(targetId, started.workspaceId)
                                                hostRegistry.refresh(targetId)
                                                if (shellScope.isActive) {
                                                    push(AidenScreen.ChatDetail(started.chatId))
                                                }
                                            } catch (cancelled: CancellationException) {
                                                throw cancelled
                                            } catch (error: Exception) {
                                                coordinator.presentError(
                                                    error.message?.takeIf { it.isNotBlank() }
                                                        ?: getString(R.string.shell_v3_error_create_chat, hostName)
                                                )
                                            } finally {
                                                scheduledAskAidenInFlight = false
                                            }
                                        }
                                    },
                                    machines = scheduledMachines,
                                    selectedMachineId = activeInstallationId,
                                    onSelectMachine = { id -> activateHost(id) }
                                )
                            }
                            AidenScreen.CatchUpFinished -> {
                                AidenCatchUpFinishedScreen(
                                    ending = inboxState.catchUpEnding ?: AidenCatchUpEnding.ALL_CAUGHT_UP,
                                    onDone = {
                                        unifiedInboxStore.dismissCatchUpEnding()
                                        shellTab = AidenAppTabV3.INBOX
                                        shellChatsSegment = AidenChatsSegment.INBOX
                                        navigator.navigate(AidenNavigationStack.Root)
                                    }
                                )
                            }
                            AidenScreen.PairDesktop -> {
                                AidenPairDesktopScreen(
                                    coordinator = coordinator,
                                    firstRun = false,
                                    onPaired = navigator::back,
                                    onNavigateBack = navigator::back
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
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        acceptDeepLink(intent.dataString)
    }

    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        if (pendingNavigationRequest.value != null) outState.putString(PENDING_DEEP_LINK_KEY, pendingDeepLink)
    }

    private fun acceptDeepLink(data: String?) {
        if (data == null) return
        val request = AidenDeepLink.parse(data)
        if (request?.destination == AidenNavigationDestination.NewChat) {
            if (request == lastExternalNewChat && (externalNewChats.waiting != null || newChatConsent.hasPendingOrActive)) return
            newChatConsent.invalidate()
            lastExternalNewChat = request
        } else if (request != null) {
            newChatConsent.invalidate()
            lastExternalNewChat = null
        }
        val container = activeContainer
        val targetInstance = request?.instanceId ?: container.coordinator.activeInstanceId
        externalNewChats.receive(request, container.coordinator.activePairing,
            container.installationStore.installations.value.firstOrNull { it.id == targetInstance }?.pairing)
        pendingDeepLink = data.takeIf { request != null }
        pendingNavigationRequest.value = request
    }

    private fun clearPendingNavigation() {
        pendingNavigationRequest.value = null
        pendingDeepLink = null
    }

    private companion object {
        const val PENDING_DEEP_LINK_KEY = "aiden.pendingDeepLink"
    }
}

/**
 * Resolves [workspaceId] strictly from the active host's workspaces; never falls back to another
 * computer's workspace or fabricates a placeholder carrying the raw identifier.
 */
internal fun aidenResolveActiveHostWorkspace(
    workspaceId: String,
    activeInstallationId: String?,
    coordinatorActiveInstanceId: String?,
    coordinatorWorkspaces: List<AidenWorkspace>,
    hostStates: List<AidenHostSummaryState>
): AidenWorkspace? {
    val activeId = activeInstallationId ?: return null
    if (coordinatorActiveInstanceId == activeId) {
        coordinatorWorkspaces.firstOrNull { it.id == workspaceId }?.let { return it }
    }
    return hostStates
        .firstOrNull { it.instanceId == activeId }
        ?.workspaces
        ?.firstOrNull { it.id == workspaceId }
}

/**
 * Builds the drawer recent chats list across hosts while filtering out chats belonging to
 * device-archived workspaces (both from live host summaries and persisted recent destinations).
 */
internal fun aidenBuildDrawerRecents(
    hostStates: List<AidenHostSummaryState>,
    machinePreferences: AidenMachinePreferencesSnapshot,
    archivedWorkspaceIdsByInstance: Map<String, Set<String>>,
    persistedRecents: List<AidenDockRecentItem>
): List<AidenDockRecentItem> {
    val derived = ArrayList<Pair<java.time.Instant, AidenDockRecentItem>>()
    val archivedChatKeys = HashSet<Pair<String, String>>()
    hostStates.forEach { state ->
        val archived = archivedWorkspaceIdsByInstance[state.instanceId].orEmpty()
        val machineName = aidenShellMachineDisplayName(state.installation, machinePreferences)
        val deviceId = state.installation.deviceId
        val workspaceNames = state.workspaces.associate { it.id to AidenNoWorkspace.label(it) }
        state.chats.forEach { chat ->
            if (chat.workspaceId in archived) {
                archivedChatKeys += state.instanceId to chat.id
            } else {
                derived += chat.updatedAt to aidenShellRecentItemForChat(
                    instanceId = state.instanceId,
                    deviceId = deviceId,
                    machineName = machineName,
                    chatId = chat.id,
                    title = chat.title,
                    workspaceName = workspaceNames[chat.workspaceId],
                    isOnline = state.isOnline
                )
            }
        }
    }
    val orderedChats = derived
        .sortedByDescending { it.first }
        .map { it.second }
    val filteredPersisted = persistedRecents.filter { item ->
        if (item.resolvedKind != AidenDockRecentKind.CHAT) return@filter false
        val target = aidenShellRecentTarget(item) as? AidenShellConversationTarget.Chat
        target == null || (target.instanceId to target.chatId) !in archivedChatKeys
    }
    return AidenDockRecents.merge(
        orderedChats + filteredPersisted,
        AidenDockRecents.DRAWER_LIMIT
    )
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun AidenWorkspaceUnavailableScreen(onNavigateBack: () -> Unit) {
    val palette = AidenTheme.palette
    val showsUp = LocalAidenShowsUpNavigation.current
    Scaffold(
        containerColor = palette.canvas,
        topBar = {
            TopAppBar(
                title = { Text(stringResource(R.string.shell_v3_workspace_unavailable_title)) },
                navigationIcon = {
                    if (showsUp) {
                        IconButton(onClick = onNavigateBack) {
                            Icon(
                                imageVector = Icons.AutoMirrored.Filled.ArrowBack,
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
        Box(
            modifier = Modifier
                .fillMaxSize()
                .padding(padding),
            contentAlignment = Alignment.Center
        ) {
            AidenEmptyState(
                icon = Icons.Outlined.Folder,
                title = stringResource(R.string.shell_v3_workspace_unavailable_title),
                body = stringResource(R.string.shell_v3_workspace_unavailable_body)
            )
        }
    }
}
