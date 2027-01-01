package sbtbiswas.AidenOnTheGo

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.consumeWindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotsViewModel
import sbtbiswas.AidenOnTheGo.features.remote.AidenConnectionState
import sbtbiswas.AidenOnTheGo.features.remote.AidenHostRegistry
import sbtbiswas.AidenOnTheGo.features.remote.AidenRemoteCoordinator
import sbtbiswas.AidenOnTheGo.features.shell.AidenAppShellV3Screen
import sbtbiswas.AidenOnTheGo.features.shell.AidenChatsSegment
import sbtbiswas.AidenOnTheGo.features.shell.AidenUnifiedInboxStore
import sbtbiswas.AidenOnTheGo.models.AidenAppNavigationV3Store
import sbtbiswas.AidenOnTheGo.models.AidenAppTabV3
import sbtbiswas.AidenOnTheGo.models.AidenDrawerPinsStore
import sbtbiswas.AidenOnTheGo.models.AidenMachinePreferencesStore
import sbtbiswas.AidenOnTheGo.persistence.AidenChatCache
import sbtbiswas.AidenOnTheGo.persistence.AidenInstallationStore
import sbtbiswas.AidenOnTheGo.persistence.AidenProductNavigationStore
import sbtbiswas.AidenOnTheGo.ui.theme.AidenAdaptiveLayoutClass
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSnackbar
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.currentAidenAdaptiveLayout

@Suppress("UNUSED_PARAMETER")
@Composable
fun ContentView(
    coordinator: AidenRemoteCoordinator,
    installationStore: AidenInstallationStore,
    navigationStore: AidenProductNavigationStore,
    chatCache: AidenChatCache,
    botsViewModel: AidenBotsViewModel,
    onNavigateToChat: (String) -> Unit,
    onNavigateToChatWithVoice: (String, Boolean) -> Unit = { chatId, _ -> onNavigateToChat(chatId) },
    onOpenDrawer: () -> Unit = {},
    onNavigateToBotProfile: (String) -> Unit,
    onNavigateToBotChat: (String) -> Unit = {},
    onNavigateToBotEditor: (String?) -> Unit,
    onNavigateToWorkspaceFiles: (String) -> Unit,
    onNavigateToWorkspaceGit: (String) -> Unit,
    onOpenSettings: () -> Unit,
    onOpenInstallations: () -> Unit,
    onNavigateToBotMemory: (String) -> Unit = onNavigateToBotProfile,
    onPairDesktop: () -> Unit,
    onNavigateToWorkspaceArtifacts: (String) -> Unit = {},
    onOpenUsage: (() -> Unit)? = null,
    hostRegistry: AidenHostRegistry? = null,
    machinePreferencesStore: AidenMachinePreferencesStore? = null,
    drawerPinsStore: AidenDrawerPinsStore? = null,
    unifiedInboxStore: AidenUnifiedInboxStore? = null,
    navigationV3Store: AidenAppNavigationV3Store? = null,
    onOpenSearch: () -> Unit = {},
    onOpenMachines: () -> Unit = {},
    onOpenMachine: (String) -> Unit = { onOpenInstallations() },
    onOpenScheduledTasks: () -> Unit = {},
    onOpenAppearance: () -> Unit = onOpenSettings,
    onStartLiveVoice: ((instanceId: String?, chatId: String?, botId: String?) -> Unit)? = null,
    onNavigateToWorkspace: (String) -> Unit = onNavigateToWorkspaceFiles,
    shellTab: AidenAppTabV3 = AidenAppTabV3.CHATS,
    onShellTabChange: (AidenAppTabV3) -> Unit = {},
    chatsSegment: AidenChatsSegment = AidenChatsSegment.HOME,
    onChatsSegmentChange: (AidenChatsSegment) -> Unit = {}
) {
    val connectionState by coordinator.connectionState.collectAsStateWithLifecycle()
    val errorMessage by coordinator.errorMessage.collectAsStateWithLifecycle()
    val connectionIssue by coordinator.connectionIssue.collectAsStateWithLifecycle()
    val compact = currentAidenAdaptiveLayout().layoutClass == AidenAdaptiveLayoutClass.COMPACT
    val showsConnectionBanner = connectionState == AidenConnectionState.OFFLINE && connectionIssue != null
    val snackbarHostState = remember { SnackbarHostState() }
    val fallbackInboxScope = remember { CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate) }
    val inboxStore = unifiedInboxStore
        ?: remember { AidenUnifiedInboxStore(scope = fallbackInboxScope) }

    DisposableEffect(Unit) {
        onDispose { fallbackInboxScope.cancel() }
    }

    LaunchedEffect(errorMessage) {
        val message = errorMessage ?: return@LaunchedEffect
        snackbarHostState.showSnackbar(message)
        coordinator.clearError()
    }

    Surface(
        modifier = Modifier.fillMaxSize(),
        color = Color.Transparent
    ) {
        Box(Modifier.fillMaxSize()) {
            Column(Modifier.fillMaxSize()) {
                if (connectionState == AidenConnectionState.OFFLINE) {
                    connectionIssue?.let { issue ->
                        Surface(color = MaterialTheme.colorScheme.surfaceContainer) {
                            Column(Modifier.fillMaxWidth().statusBarsPadding().padding(16.dp)) {
                                Text(
                                    text = issue.titleRes?.let { stringResource(it) } ?: issue.title,
                                    style = MaterialTheme.typography.titleSmall
                                )
                                installationStore.activeInstallation?.let { installation ->
                                    Text(installation.name, style = MaterialTheme.typography.labelMedium)
                                    installation.lastConnectedAt?.let { last ->
                                        val formatted = java.text.DateFormat.getDateTimeInstance(
                                            java.text.DateFormat.SHORT,
                                            java.text.DateFormat.SHORT
                                        ).format(java.util.Date.from(last))
                                        Text(
                                            text = stringResource(R.string.connection_last_connected, formatted),
                                            style = MaterialTheme.typography.bodySmall
                                        )
                                    }
                                }
                                Text(
                                    text = issue.messageRes?.let { stringResource(it) } ?: issue.message,
                                    style = MaterialTheme.typography.bodySmall
                                )
                                if (issue.canRetry) {
                                    TextButton(onClick = { coordinator.refreshClient() }) {
                                        Text(stringResource(R.string.connection_retry))
                                    }
                                }
                                if (issue.pairAgain) {
                                    TextButton(onClick = onPairDesktop) {
                                        Text(stringResource(R.string.connection_pair_again))
                                    }
                                }
                            }
                        }
                    }
                }
                AidenAppShellV3Screen(
                    coordinator = coordinator,
                    installationStore = installationStore,
                    navigationStore = navigationStore,
                    hostRegistry = hostRegistry,
                    machinePreferencesStore = machinePreferencesStore,
                    drawerPinsStore = drawerPinsStore,
                    unifiedInboxStore = inboxStore,
                    navigationV3Store = navigationV3Store,
                    botsViewModel = botsViewModel,
                    shellTab = shellTab,
                    onShellTabChange = onShellTabChange,
                    chatsSegment = chatsSegment,
                    onChatsSegmentChange = onChatsSegmentChange,
                    onNavigateToChat = onNavigateToChat,
                    onNavigateToBotProfile = onNavigateToBotProfile,
                    onNavigateToBotChat = onNavigateToBotChat,
                    onNavigateToBotEditor = onNavigateToBotEditor,
                    onNavigateToBotMemory = onNavigateToBotMemory,
                    onNavigateToWorkspace = onNavigateToWorkspace,
                    onNavigateToWorkspaceFiles = onNavigateToWorkspaceFiles,
                    onNavigateToWorkspaceGit = onNavigateToWorkspaceGit,
                    onNavigateToWorkspaceArtifacts = onNavigateToWorkspaceArtifacts,
                    onOpenSettings = onOpenSettings,
                    onOpenMachines = onOpenMachines,
                    onOpenMachine = onOpenMachine,
                    onOpenSearch = onOpenSearch,
                    onOpenScheduledTasks = onOpenScheduledTasks,
                    onOpenUsage = onOpenUsage,
                    onOpenAppearance = onOpenAppearance,
                    onPairDesktop = onPairDesktop,
                    onStartLiveVoice = onStartLiveVoice,
                    onNavigateToChatWithVoice = onNavigateToChatWithVoice,
                    onOpenDrawer = onOpenDrawer,
                    useExternalNavigationChrome = true,
                    modifier = Modifier
                        .fillMaxWidth()
                        .weight(1f)
                        .then(
                            if (showsConnectionBanner) {
                                Modifier.consumeWindowInsets(WindowInsets.statusBars)
                            } else {
                                Modifier
                            }
                        )
                )
            }
            SnackbarHost(
                hostState = snackbarHostState,
                modifier = Modifier
                    .align(Alignment.BottomCenter)
                    .navigationBarsPadding()
                    .padding(bottom = if (compact) 96.dp else 12.dp),
                snackbar = { data -> AidenSnackbar(data) }
            )
        }
    }
}
