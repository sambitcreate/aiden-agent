package sbtbiswas.AidenOnTheGo.features.settings

import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Contrast
import androidx.compose.material.icons.outlined.Dns
import androidx.compose.material.icons.outlined.GraphicEq
import androidx.compose.material.icons.outlined.Info
import androidx.compose.material.icons.outlined.Laptop
import androidx.compose.material.icons.outlined.Mic
import androidx.compose.material.icons.outlined.Notifications
import androidx.compose.material.icons.outlined.RecordVoiceOver
import androidx.compose.material.icons.outlined.SdStorage
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleEventEffect
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.config.AidenAppearanceStore
import sbtbiswas.AidenOnTheGo.config.AidenVoiceInputStore
import sbtbiswas.AidenOnTheGo.features.chat.AidenAgentSliderController
import sbtbiswas.AidenOnTheGo.features.chat.AidenAgentSliderHostSnapshot
import sbtbiswas.AidenOnTheGo.features.chat.AidenAgentSliderLoadError
import sbtbiswas.AidenOnTheGo.features.chat.AidenAgentSliderPreferenceTransport
import sbtbiswas.AidenOnTheGo.features.chat.AidenAgentSliderSettingsUiState
import sbtbiswas.AidenOnTheGo.features.remote.AidenRemoteCoordinator
import sbtbiswas.AidenOnTheGo.models.READ_ALOUD_SETUP_GUIDANCE
import sbtbiswas.AidenOnTheGo.navigation.AidenSettingsPage
import sbtbiswas.AidenOnTheGo.notifications.AidenNotificationPreferences
import sbtbiswas.AidenOnTheGo.notifications.AidenNotificationPreferencesStore
import sbtbiswas.AidenOnTheGo.persistence.AidenInstallationStore
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme

/** Routes a Settings destination to its page. Every page is a full screen with its own back. */
@Composable
fun AidenSettingsDestination(
    page: AidenSettingsPage,
    settingsStore: AidenSettingsStore,
    approvalSettings: AidenApprovalSettingsController,
    appearanceStore: AidenAppearanceStore,
    voiceInputStore: AidenVoiceInputStore,
    installationStore: AidenInstallationStore,
    onNavigate: (AidenSettingsPage) -> Unit,
    onOpenInstallations: () -> Unit,
    onNavigateBack: () -> Unit,
    coordinator: AidenRemoteCoordinator? = null,
    notificationPreferencesStore: AidenNotificationPreferencesStore? = null,
    memorySettingsController: AidenMemorySettingsController? = null
) {
    val installations by installationStore.installations.collectAsStateWithLifecycle()
    val activeId by installationStore.activeInstallationId.collectAsStateWithLifecycle()
    val active = installations.firstOrNull { it.id == activeId }
    // The pages need both: approvals:settings opens them, approval:respond lets this phone answer.
    val approvalsAvailable = active?.let {
        it.hasNegotiatedAccess(AidenRemoteCapability.APPROVALS_SETTINGS) && it.hasNegotiatedAccess(AidenRemoteCapability.APPROVAL_RESPOND)
    } == true
    when (page) {
        AidenSettingsPage.ROOT -> {
            AidenSettingsScreen(
                store = settingsStore,
                voiceInputStore = voiceInputStore,
                connectedDesktopName = active?.name,
                approvalSettings = approvalSettings.takeIf { approvalsAvailable },
                coordinator = coordinator,
                onNavigate = onNavigate,
                onOpenInstallations = onOpenInstallations,
                onNavigateBack = onNavigateBack
            )
        }
        AidenSettingsPage.APPEARANCE -> AidenAppearanceSettingsScreen(appearanceStore, onNavigateBack, showsToolActivity = active?.offersBotUx == true)
        AidenSettingsPage.VOICE -> AidenVoiceSettingsScreen(settingsStore, voiceInputStore, onNavigateBack)
        AidenSettingsPage.PROVIDERS -> AidenProviderSettingsScreen(
            store = settingsStore,
            onAddProvider = { onNavigate(AidenSettingsPage.ADD_PROVIDER) },
            onNavigateBack = onNavigateBack
        )
        AidenSettingsPage.ADD_PROVIDER -> AidenAddProviderScreen(settingsStore, onNavigateBack)
        AidenSettingsPage.ABOUT -> AidenAboutSettingsScreen(onNavigateBack)
        AidenSettingsPage.APPROVALS -> AidenApprovalSettingsScreen(
            controller = approvalSettings,
            available = approvalsAvailable,
            onOpenRules = { onNavigate(AidenSettingsPage.APPROVAL_RULES) },
            onNavigateBack = onNavigateBack
        )
        AidenSettingsPage.APPROVAL_RULES -> AidenApprovalRulesScreen(approvalSettings, approvalsAvailable, onNavigateBack)
        AidenSettingsPage.AGENT_SLIDER -> {
            val activeCoordinator = coordinator
            if (activeCoordinator == null) {
                AidenAgentSliderSettingsScreen(
                    state = AidenAgentSliderSettingsUiState(error = AidenAgentSliderLoadError.NOT_CONNECTED),
                    onRetry = {},
                    onNavigateBack = onNavigateBack
                )
            } else {
                val controller = rememberAgentSliderSettingsController(activeCoordinator, active?.instanceId)
                AidenAgentSliderSettingsScreen(controller = controller, onNavigateBack = onNavigateBack)
            }
        }
        AidenSettingsPage.NOTIFICATIONS -> AidenNotificationSettingsRoute(
            store = notificationPreferencesStore,
            onNavigateBack = onNavigateBack
        )
        AidenSettingsPage.MAC_TRANSCRIPTION -> {
            val activeCoordinator = coordinator
            if (activeCoordinator == null) {
                AidenSettingsUnavailablePage(
                    title = stringResource(R.string.settings_parity_mac_transcription_title),
                    message = stringResource(R.string.settings_connect_to_manage),
                    onNavigateBack = onNavigateBack
                )
            } else {
                AidenMacTranscriptionSettingsScreen(
                    voiceInputStore = voiceInputStore,
                    coordinator = activeCoordinator,
                    onNavigateBack = onNavigateBack
                )
            }
        }
        AidenSettingsPage.MEMORY -> {
            val activeCoordinator = coordinator
            if (activeCoordinator == null) {
                AidenMemorySettingsScreen(
                    state = AidenMemorySettingsUiState(failure = AidenMemorySettingsFailure.OFFLINE),
                    onToggle = {},
                    onRetry = {},
                    onNavigateBack = onNavigateBack
                )
            } else if (memorySettingsController != null) {
                AidenMemorySettingsScreen(
                    coordinator = activeCoordinator,
                    controller = memorySettingsController,
                    onNavigateBack = onNavigateBack
                )
            } else {
                val controller = remember(activeCoordinator) { AidenMemorySettingsController() }
                DisposableEffect(controller) {
                    onDispose { controller.close() }
                }
                AidenMemorySettingsScreen(
                    coordinator = activeCoordinator,
                    controller = controller,
                    onNavigateBack = onNavigateBack
                )
            }
        }
    }
}

/**
 * Settings root, in the same order as iOS: connected desktop, providers, memory, voice
 * input, Read Aloud, appearance, about. Cached desktop values render immediately and
 * refresh in the background whenever the page is entered or the app resumes.
 */
@Composable
fun AidenSettingsScreen(
    store: AidenSettingsStore,
    voiceInputStore: AidenVoiceInputStore,
    connectedDesktopName: String?,
    onNavigate: (AidenSettingsPage) -> Unit,
    approvalSettings: AidenApprovalSettingsController? = null,
    onOpenInstallations: () -> Unit,
    onNavigateBack: () -> Unit,
    coordinator: AidenRemoteCoordinator? = null
) {
    val state by store.state.collectAsStateWithLifecycle()
    val voiceMode by voiceInputStore.mode.collectAsStateWithLifecycle()
    val config = AidenTheme.config
    val agentSliderAvailability = rememberAgentSliderRootAvailability(coordinator)
    val sliderCoordinator = coordinator?.takeIf { agentSliderAvailability.offered }
    val sliderInstanceId = agentSliderAvailability.instanceId
    LifecycleEventEffect(Lifecycle.Event.ON_RESUME) { store.refresh() }

    AidenSettingsScaffold(
        title = stringResource(R.string.settings_title),
        onNavigateBack = onNavigateBack
    ) {
        if (sliderCoordinator != null && sliderInstanceId != null) {
            item(key = "agent-slider") {
                AidenAgentSliderRootGroup(
                    coordinator = sliderCoordinator,
                    instanceId = sliderInstanceId,
                    onOpen = { onNavigate(AidenSettingsPage.AGENT_SLIDER) }
                )
            }
        }
        item(key = "desktop") {
            AidenSettingsGroup(title = stringResource(R.string.settings_group_desktop)) {
                row {
                    AidenSettingsNavigationRow(
                        headline = stringResource(R.string.settings_connected_desktop),
                        supporting = connectedDesktopName ?: stringResource(R.string.settings_not_connected),
                        leadingIcon = Icons.Outlined.Laptop,
                        onClick = onOpenInstallations
                    )
                }
            }
        }
        item(key = "providers") {
            val supporting = when {
                state.providers != null -> pluralStringResource(
                    R.plurals.settings_providers_connected,
                    state.providers!!.size,
                    state.providers!!.size
                )
                state.providersFailure != null -> stringResource(R.string.settings_providers_unavailable)
                !state.isConnected -> stringResource(R.string.settings_connect_to_manage)
                else -> null
            }
            AidenSettingsGroup(
                title = stringResource(R.string.settings_group_providers),
                footer = stringResource(R.string.settings_providers_footer)
            ) {
                row {
                    AidenSettingsNavigationRow(
                        headline = stringResource(R.string.settings_providers),
                        supporting = supporting,
                        supportingLoading = state.isLoadingProviders,
                        leadingIcon = Icons.Outlined.Dns,
                        onClick = { onNavigate(AidenSettingsPage.PROVIDERS) }
                    )
                }
            }
        }
        if (approvalSettings != null) {
            item(key = "approvals") { AidenApprovalsRootGroup(approvalSettings, onNavigate) }
        }
        item(key = "memory") {
            AidenSettingsMemoryGroup(
                state = state,
                onOpen = { onNavigate(AidenSettingsPage.MEMORY) }
            )
        }
        item(key = "notifications") {
            AidenSettingsGroup(title = null) {
                row {
                    val alerts = stringResource(R.string.settings_parity_notifications_alerts_group)
                    val privacy = stringResource(R.string.settings_parity_notifications_privacy_group)
                    AidenSettingsNavigationRow(
                        headline = stringResource(R.string.settings_parity_notifications_title),
                        supporting = "$alerts · $privacy",
                        leadingIcon = Icons.Outlined.Notifications,
                        onClick = { onNavigate(AidenSettingsPage.NOTIFICATIONS) }
                    )
                }
            }
        }
        item(key = "voice") {
            AidenSettingsGroup(title = stringResource(R.string.settings_group_voice)) {
                row {
                    AidenSettingsNavigationRow(
                        headline = stringResource(R.string.settings_transcription),
                        supporting = voiceMode.title,
                        leadingIcon = Icons.Outlined.Mic,
                        onClick = { onNavigate(AidenSettingsPage.VOICE) }
                    )
                }
                row {
                    AidenSettingsNavigationRow(
                        headline = stringResource(R.string.settings_parity_mac_transcription_title),
                        supporting = stringResource(R.string.voice_group_desktop_model),
                        leadingIcon = Icons.Outlined.GraphicEq,
                        onClick = { onNavigate(AidenSettingsPage.MAC_TRANSCRIPTION) }
                    )
                }
            }
        }
        item(key = "read-aloud") {
            val readAloud = state.readAloud
            val supporting = when {
                readAloud?.ready == true -> stringResource(R.string.settings_read_aloud_ready)
                readAloud != null -> stringResource(R.string.settings_read_aloud_setup)
                state.readAloudFailure != null || !state.isConnected -> stringResource(R.string.settings_read_aloud_unavailable)
                else -> null
            }
            AidenSettingsGroup(
                title = stringResource(R.string.settings_group_read_aloud),
                footer = READ_ALOUD_SETUP_GUIDANCE
            ) {
                row {
                    AidenSettingsValueRow(
                        headline = stringResource(R.string.settings_read_aloud),
                        supporting = supporting,
                        supportingLoading = state.isLoadingReadAloud,
                        leadingIcon = Icons.Outlined.RecordVoiceOver
                    )
                }
            }
        }
        item(key = "appearance") {
            AidenSettingsGroup(title = stringResource(R.string.settings_group_appearance)) {
                row {
                    AidenSettingsNavigationRow(
                        headline = stringResource(R.string.settings_appearance),
                        supporting = "${config.preset.title} · ${config.mode.title}",
                        leadingIcon = Icons.Outlined.Contrast,
                        onClick = { onNavigate(AidenSettingsPage.APPEARANCE) }
                    )
                }
            }
        }
        item(key = "about") {
            AidenSettingsGroup(title = stringResource(R.string.settings_group_about)) {
                row {
                    AidenSettingsNavigationRow(
                        headline = stringResource(R.string.settings_about),
                        supporting = stringResource(R.string.settings_about_supporting),
                        leadingIcon = Icons.Outlined.Info,
                        onClick = { onNavigate(AidenSettingsPage.ABOUT) }
                    )
                }
            }
        }
    }
}

/**
 * Memory on the paired desktop as one navigation row with its current On/Off state.
 * The Memory page owns the switch, so leaving it never cancels an in-flight save.
 */
@Composable
internal fun AidenSettingsMemoryGroup(
    state: AidenSettingsState,
    onOpen: () -> Unit = {}
) {
    val memory = state.memory
    val supporting = when {
        state.memoryFailure == AidenSettingsFailure.SAVE_FAILED ->
            stringResource(R.string.settings_memory_save_failed)
        state.memoryFailure == AidenSettingsFailure.UNAVAILABLE && memory != null ->
            stringResource(R.string.settings_memory_stale)
        memory != null -> {
            val status = stringResource(
                if (memory.enabled) R.string.settings_parity_notifications_status_on
                else R.string.settings_parity_notifications_status_off
            )
            "${stringResource(R.string.settings_use_memory)} · $status"
        }
        state.memoryFailure == AidenSettingsFailure.UNAVAILABLE ->
            stringResource(R.string.settings_memory_unavailable)
        !state.isConnected -> stringResource(R.string.settings_connect_to_manage)
        else -> null
    }
    AidenSettingsGroup(
        title = null,
        footer = stringResource(R.string.settings_memory_footer)
    ) {
        row {
            AidenSettingsNavigationRow(
                headline = stringResource(R.string.settings_group_memory),
                supporting = supporting,
                supportingLoading = state.isLoadingMemory,
                leadingIcon = Icons.Outlined.SdStorage,
                onClick = onOpen
            )
        }
    }
}

@Composable
private fun AidenNotificationSettingsRoute(
    store: AidenNotificationPreferencesStore?,
    onNavigateBack: () -> Unit
) {
    if (store != null) {
        val preferences by store.preferences.collectAsStateWithLifecycle()
        AidenNotificationSettingsScreen(
            state = preferences.toNotificationSettingsState(),
            callbacks = AidenNotificationSettingsCallbacks(
                onHideSensitiveDetailsChange = { enabled ->
                    store.update { it.copy(hideSensitiveOnLockScreen = enabled) }
                },
                onApprovalsAndQuestionsChange = { enabled ->
                    store.update { it.copy(approvalsAndQuestionsEnabled = enabled) }
                },
                onFinishedRunsChange = { enabled ->
                    store.update { it.copy(finishedRunsEnabled = enabled) }
                },
                onBotRoutinesChange = { enabled ->
                    store.update { it.copy(botRoutinesEnabled = enabled) }
                },
                onLiveUpdatesChange = { enabled ->
                    store.update { it.copy(liveUpdatesEnabled = enabled) }
                }
            ),
            onNavigateBack = onNavigateBack
        )
    } else {
        var preferences by remember { mutableStateOf(AidenNotificationPreferences()) }
        AidenNotificationSettingsScreen(
            state = preferences.toNotificationSettingsState(),
            callbacks = AidenNotificationSettingsCallbacks(
                onHideSensitiveDetailsChange = { enabled ->
                    preferences = preferences.copy(hideSensitiveOnLockScreen = enabled)
                },
                onApprovalsAndQuestionsChange = { enabled ->
                    preferences = preferences.copy(approvalsAndQuestionsEnabled = enabled)
                },
                onFinishedRunsChange = { enabled ->
                    preferences = preferences.copy(finishedRunsEnabled = enabled)
                },
                onBotRoutinesChange = { enabled ->
                    preferences = preferences.copy(botRoutinesEnabled = enabled)
                },
                onLiveUpdatesChange = { enabled ->
                    preferences = preferences.copy(liveUpdatesEnabled = enabled)
                }
            ),
            onNavigateBack = onNavigateBack
        )
    }
}

@Composable
private fun AidenSettingsUnavailablePage(
    title: String,
    message: String,
    onNavigateBack: () -> Unit
) {
    AidenSettingsScaffold(title = title, onNavigateBack = onNavigateBack) {
        item(key = "unavailable") {
            AidenSettingsGroup(title = null) {
                row {
                    AidenSettingsMessageRow(message)
                }
            }
        }
    }
}

private fun AidenNotificationPreferences.toNotificationSettingsState(): AidenNotificationSettingsState =
    AidenNotificationSettingsState(
        hideSensitiveDetailsOnLockScreen = hideSensitiveOnLockScreen,
        approvalsAndQuestions = approvalsAndQuestionsEnabled,
        finishedRuns = finishedRunsEnabled,
        botRoutines = botRoutinesEnabled,
        liveUpdates = liveUpdatesEnabled
    )

private data class AidenAgentSliderRootAvailability(
    val instanceId: String?,
    val offered: Boolean
)

@Composable
private fun rememberAgentSliderRootAvailability(coordinator: AidenRemoteCoordinator?): AidenAgentSliderRootAvailability {
    if (coordinator == null) return AidenAgentSliderRootAvailability(instanceId = null, offered = false)
    val installations by coordinator.installationStore.installations.collectAsStateWithLifecycle()
    val activeId by coordinator.installationStore.activeInstallationId.collectAsStateWithLifecycle()
    val active = installations.firstOrNull { it.id == activeId }
    return AidenAgentSliderRootAvailability(
        instanceId = active?.instanceId,
        offered = active?.hasNegotiatedAccess(AidenRemoteCapability.CHAT_AGENT_SLIDER) == true
    )
}

@Composable
private fun AidenAgentSliderRootGroup(
    coordinator: AidenRemoteCoordinator,
    instanceId: String,
    onOpen: () -> Unit
) {
    val controller = rememberAgentSliderSettingsController(coordinator, instanceId)
    val state by controller.state.collectAsStateWithLifecycle()
    val client by coordinator.client.collectAsStateWithLifecycle()
    LaunchedEffect(controller, client) {
        controller.loadSettings()
    }
    AidenSettingsGroup(title = null) {
        row {
            AidenAgentSliderRootRow(
                catalog = state.settings.catalog,
                unreadable = state.settings.unreadable,
                failed = state.settings.error != null,
                onClick = onOpen
            )
        }
    }
}

@Composable
private fun rememberAgentSliderSettingsController(
    coordinator: AidenRemoteCoordinator,
    instanceId: String?
): AidenAgentSliderController {
    val scope = rememberCoroutineScope()
    val transport = remember(coordinator) {
        AidenAgentSliderPreferenceTransport(
            store = coordinator.modelPreferenceStore,
            hostLoader = { requestedInstanceId ->
                val installation = coordinator.installationStore.activeInstallation
                val currentInstanceId = installation?.instanceId
                val client = coordinator.client.value
                if (client == null || installation == null || currentInstanceId == null ||
                    !installation.hasNegotiatedAccess(AidenRemoteCapability.CHAT_AGENT_SLIDER) ||
                    (requestedInstanceId != null && requestedInstanceId != currentInstanceId) ||
                    !coordinator.holdsReadAuthority(client, currentInstanceId)
                ) {
                    null
                } else {
                    // Let a connected read failure propagate so the controller reports FAILED,
                    // not the NOT_CONNECTED a null host would mean.
                    val catalog = client.modelCatalog()
                    if (coordinator.client.value !== client ||
                        coordinator.installationStore.activeInstallation?.instanceId != currentInstanceId
                    ) {
                        null
                    } else {
                        val serverCapabilities = coordinator.serverInfo.value?.serverCapabilities ?: installation.serverCapabilities
                        AidenAgentSliderHostSnapshot(
                            instanceId = currentInstanceId,
                            catalog = catalog,
                            unreadable = catalog.agentSlider == null &&
                                serverCapabilities?.contains(AidenRemoteCapability.CHAT_AGENT_SLIDER) == true,
                            permitted = true
                        )
                    }
                }
            },
            chatLoader = { _, _ -> null }
        )
    }
    val controller = remember(scope, transport, instanceId) {
        AidenAgentSliderController(
            scope = scope,
            transport = transport,
            initialInstanceId = instanceId
        )
    }
    DisposableEffect(controller) {
        onDispose { controller.close() }
    }
    return controller
}
