package sbtbiswas.AidenOnTheGo

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.ui.unit.dp
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Surface
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.Alignment
import androidx.compose.ui.res.stringResource
import sbtbiswas.AidenOnTheGo.features.remote.AidenConnectionState
import sbtbiswas.AidenOnTheGo.features.remote.AidenPairDesktopScreen
import sbtbiswas.AidenOnTheGo.features.remote.AidenProductShellScreen
import sbtbiswas.AidenOnTheGo.features.remote.AidenRemoteCoordinator
import sbtbiswas.AidenOnTheGo.persistence.AidenInstallationStore
import sbtbiswas.AidenOnTheGo.persistence.AidenChatCache
import sbtbiswas.AidenOnTheGo.persistence.AidenProductNavigationStore
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotsViewModel
import sbtbiswas.AidenOnTheGo.ui.theme.AidenMotion
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSnackbar
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import androidx.lifecycle.compose.collectAsStateWithLifecycle

@Composable
fun ContentView(
    coordinator: AidenRemoteCoordinator,
    installationStore: AidenInstallationStore,
    navigationStore: AidenProductNavigationStore,
    chatCache: AidenChatCache,
    botsViewModel: AidenBotsViewModel,
    onNavigateToChat: (String) -> Unit,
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
    onOpenUsage: (() -> Unit)? = null
) {
    val connectionState by coordinator.connectionState.collectAsStateWithLifecycle()
    val errorMessage by coordinator.errorMessage.collectAsStateWithLifecycle()
    val connectionIssue by coordinator.connectionIssue.collectAsStateWithLifecycle()
    val snackbarHostState = remember { SnackbarHostState() }

    LaunchedEffect(errorMessage) {
        val message = errorMessage ?: return@LaunchedEffect
        snackbarHostState.showSnackbar(message)
        coordinator.clearError()
    }

    Surface(
        modifier = Modifier.fillMaxSize(),
        color = AidenTheme.palette.canvas
    ) {
        Box(Modifier.fillMaxSize()) {
            val reduceMotion = aidenReduceMotion()
            Column(Modifier.fillMaxSize()) {
            if (connectionState == AidenConnectionState.OFFLINE) connectionIssue?.let { issue ->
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
                        if (issue.pairAgain) TextButton(onClick = onPairDesktop) { Text(stringResource(R.string.connection_pair_again)) }
                    }
                }
            }
            AnimatedContent(
                targetState = connectionState,
                contentKey = { it == AidenConnectionState.NEEDS_PAIRING },
                transitionSpec = {
                    fadeIn(AidenMotion.nonSpatial(reduceMotion)) togetherWith
                        fadeOut(AidenMotion.nonSpatial(reduceMotion))
                },
                label = "ContentViewTransition"
            ) { state ->
                when (state) {
                AidenConnectionState.NEEDS_PAIRING -> {
                    // First run: nowhere to go back to, so the pair flow has no close action.
                    AidenPairDesktopScreen(
                        coordinator = coordinator,
                        firstRun = true,
                        onPaired = { coordinator.refreshClient() },
                        onNavigateBack = null,
                        installationStore = installationStore,
                        onOpenSettings = onOpenSettings
                    )
                }
                AidenConnectionState.CONNECTING,
                AidenConnectionState.CONNECTED,
                AidenConnectionState.OFFLINE -> {
                    AidenProductShellScreen(
                        coordinator = coordinator,
                        navigationStore = navigationStore,
                        installationStore = installationStore,
                        chatCache = chatCache,
                        botsViewModel = botsViewModel,
                        onNavigateToChat = onNavigateToChat,
                        onNavigateToBotProfile = onNavigateToBotProfile,
                        onNavigateToBotChat = onNavigateToBotChat,
                        onNavigateToBotEditor = onNavigateToBotEditor,
                        onNavigateToWorkspaceFiles = onNavigateToWorkspaceFiles,
                        onNavigateToWorkspaceGit = onNavigateToWorkspaceGit,
                        onOpenSettings = onOpenSettings,
                        onOpenInstallations = onOpenInstallations,
                        onNavigateToBotMemory = onNavigateToBotMemory,
                        onNavigateToWorkspaceArtifacts = onNavigateToWorkspaceArtifacts,
                        onOpenUsage = onOpenUsage
                    )
                }
                }
            }
            }
            SnackbarHost(
                hostState = snackbarHostState,
                modifier = Modifier
                    .align(Alignment.BottomCenter)
                    .navigationBarsPadding()
                    .padding(bottom = 12.dp),
                snackbar = { data -> AidenSnackbar(data) }
            )
        }
    }
}
