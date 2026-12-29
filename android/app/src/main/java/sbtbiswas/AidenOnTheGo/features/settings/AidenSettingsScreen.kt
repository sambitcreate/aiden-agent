package sbtbiswas.AidenOnTheGo.features.settings

import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Contrast
import androidx.compose.material.icons.outlined.Dns
import androidx.compose.material.icons.outlined.Info
import androidx.compose.material.icons.outlined.Laptop
import androidx.compose.material.icons.outlined.Mic
import androidx.compose.material.icons.outlined.RecordVoiceOver
import androidx.compose.material.icons.outlined.SdStorage
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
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
    coordinator: AidenRemoteCoordinator? = null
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
        // Phase 4 Glue wires these pages to the full Notifications, Mac Transcription, and Memory screens.
        AidenSettingsPage.NOTIFICATIONS,
        AidenSettingsPage.MAC_TRANSCRIPTION,
        AidenSettingsPage.MEMORY -> Unit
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
            AidenSettingsMemoryGroup(state = state, onToggle = store::setMemoryEnabled)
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
 * Memory on the paired desktop. Unknown state shows a placeholder rather than a fake On,
 * the whole row toggles, and a failed save rolls back with an inline error.
 */
@Composable
internal fun AidenSettingsMemoryGroup(state: AidenSettingsState, onToggle: (Boolean) -> Unit) {
    val headline = stringResource(R.string.settings_use_memory)
    AidenSettingsGroup(
        title = stringResource(R.string.settings_group_memory),
        footer = stringResource(R.string.settings_memory_footer),
        error = when (state.memoryFailure) {
            AidenSettingsFailure.SAVE_FAILED -> stringResource(R.string.settings_memory_save_failed)
            AidenSettingsFailure.UNAVAILABLE -> if (state.memory != null) stringResource(R.string.settings_memory_stale) else null
            null -> null
        }
    ) {
        row {
            val memory = state.memory
            if (memory != null || state.isLoadingMemory) {
                AidenSettingsSwitchRow(
                    headline = headline,
                    checked = memory?.enabled,
                    enabled = state.isConnected && !state.isSavingMemory,
                    leadingIcon = Icons.Outlined.SdStorage,
                    onCheckedChange = onToggle
                )
            } else {
                AidenSettingsValueRow(
                    headline = headline,
                    supporting = stringResource(
                        if (state.isConnected) R.string.settings_memory_unavailable else R.string.settings_connect_to_manage
                    ),
                    leadingIcon = Icons.Outlined.SdStorage
                )
            }
        }
    }
}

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
