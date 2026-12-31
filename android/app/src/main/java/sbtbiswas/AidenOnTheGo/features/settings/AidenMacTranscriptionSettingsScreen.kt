package sbtbiswas.AidenOnTheGo.features.settings

import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.calculateEndPadding
import androidx.compose.foundation.layout.calculateStartPadding
import androidx.compose.foundation.layout.consumeWindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.outlined.Download
import androidx.compose.material.icons.outlined.GraphicEq
import androidx.compose.material.icons.outlined.Refresh
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LargeTopAppBar
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.ScaffoldDefaults
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.material3.ripple
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.config.AidenVoiceInputStore
import sbtbiswas.AidenOnTheGo.features.remote.AidenConnectionState
import sbtbiswas.AidenOnTheGo.features.remote.AidenRemoteCoordinator
import sbtbiswas.AidenOnTheGo.models.AidenInstallation
import sbtbiswas.AidenOnTheGo.models.AidenServer
import sbtbiswas.AidenOnTheGo.models.AidenSpeechModel
import sbtbiswas.AidenOnTheGo.models.AidenSpeechStatus
import sbtbiswas.AidenOnTheGo.navigation.LocalAidenShowsUpNavigation
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteClient
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteClientException
import sbtbiswas.AidenOnTheGo.ui.theme.AidenButtonDefaults
import sbtbiswas.AidenOnTheGo.ui.theme.AidenShape
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.LocalAidenHaptics

/**
 * Optional speech-transcription capability for hosts that advertise it. Existing hosts serve
 * `/speech` behind `server:read` and `chat:write`, so both routes stay supported.
 */
internal val AidenRemoteCapability.Companion.SPEECH_TRANSCRIBE: AidenRemoteCapability
    get() = AidenRemoteCapability("speech:transcribe")

/** Whether this phone may read and change speech models on the paired host. */
object AidenMacTranscriptionCapability {
    fun hasAccess(
        deviceCapabilities: List<AidenRemoteCapability>,
        serverCapabilities: List<AidenRemoteCapability>?
    ): Boolean {
        fun negotiated(capability: AidenRemoteCapability): Boolean =
            capability in deviceCapabilities && (serverCapabilities == null || capability in serverCapabilities)
        return negotiated(AidenRemoteCapability.SPEECH_TRANSCRIBE) ||
            (negotiated(AidenRemoteCapability.SERVER_READ) && negotiated(AidenRemoteCapability.CHAT_WRITE))
    }
}

internal fun supportsMacTranscription(installation: AidenInstallation?, server: AidenServer?): Boolean {
    if (installation == null) return false
    if (installation.hasNegotiatedAccess(AidenRemoteCapability.SPEECH_TRANSCRIBE)) return true
    val serverCapabilities = server?.serverCapabilities ?: installation.serverCapabilities
    return AidenMacTranscriptionCapability.hasAccess(installation.deviceCapabilities, serverCapabilities)
}

/** Whether the paired computer's speech models can be used right now. */
enum class AidenMacTranscriptionAvailability {
    ONLINE,
    OFFLINE,
    NOT_SUPPORTED;

    companion object {
        fun resolve(
            connected: Boolean,
            hasTranscriptionCapability: Boolean,
            speechUnsupported: Boolean = false
        ): AidenMacTranscriptionAvailability = when {
            !connected -> OFFLINE
            !hasTranscriptionCapability || speechUnsupported -> NOT_SUPPORTED
            else -> ONLINE
        }
    }
}

/** The speech models shown only when the computer is online and supported. */
fun AidenMacTranscriptionAvailability.models(speech: AidenSpeechStatus?): List<AidenSpeechModel> =
    if (this == AidenMacTranscriptionAvailability.ONLINE) speech?.models.orEmpty() else emptyList()

fun AidenMacTranscriptionAvailability.selectedModelId(speech: AidenSpeechStatus?): String? =
    if (this == AidenMacTranscriptionAvailability.ONLINE) speech?.selectedModelId else null

private enum class AidenMacTranscriptionError { LOAD_FAILED, ACTION_FAILED }

private sealed interface AidenMacSpeechLoadResult {
    data class Loaded(val status: AidenSpeechStatus) : AidenMacSpeechLoadResult
    data object Unsupported : AidenMacSpeechLoadResult
    data object Failed : AidenMacSpeechLoadResult
    data object Stale : AidenMacSpeechLoadResult
}

/**
 * Settings → Computer Transcription: the paired computer's speech engine, models, and
 * privacy note. Input mode lives on the Voice settings page so the choice has one home.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Suppress("UNUSED_PARAMETER")
@Composable
fun AidenMacTranscriptionSettingsScreen(
    voiceInputStore: AidenVoiceInputStore,
    coordinator: AidenRemoteCoordinator,
    onNavigateBack: () -> Unit
) {
    val client by coordinator.client.collectAsStateWithLifecycle()
    val serverInfo by coordinator.serverInfo.collectAsStateWithLifecycle()
    val connectionState by coordinator.connectionState.collectAsStateWithLifecycle()
    val installations by coordinator.installationStore.installations.collectAsStateWithLifecycle()
    val activeId by coordinator.installationStore.activeInstallationId.collectAsStateWithLifecycle()
    val installation = installations.firstOrNull { it.id == activeId }
    val instanceId = installation?.instanceId
    val connected = client != null &&
        instanceId != null &&
        connectionState == AidenConnectionState.CONNECTED &&
        coordinator.holdsReadAuthority(client, instanceId)
    val hasCapability = remember(installation, serverInfo) { supportsMacTranscription(installation, serverInfo) }
    val haptics = LocalAidenHaptics.current

    var speechStatus by remember(instanceId) { mutableStateOf<AidenSpeechStatus?>(null) }
    var isLoading by remember(instanceId) { mutableStateOf(false) }
    var isPullRefreshing by remember(instanceId) { mutableStateOf(false) }
    var hostUnsupported by remember(instanceId) { mutableStateOf(false) }
    var error by remember(instanceId) { mutableStateOf<AidenMacTranscriptionError?>(null) }
    var actionInFlight by remember(instanceId) { mutableStateOf(false) }
    var reloadToken by remember(instanceId) { mutableIntStateOf(0) }
    val scope = rememberCoroutineScope()

    LaunchedEffect(client, instanceId, connected, hasCapability, reloadToken) {
        val activeClient = client
        val activeInstance = instanceId
        if (activeClient == null || activeInstance == null || !connected || !hasCapability) {
            speechStatus = null
            isLoading = false
            isPullRefreshing = false
            hostUnsupported = false
            error = null
            return@LaunchedEffect
        }
        isLoading = speechStatus == null
        when (val result = loadMacSpeechStatus(coordinator, activeClient, activeInstance)) {
            is AidenMacSpeechLoadResult.Loaded -> {
                speechStatus = result.status
                hostUnsupported = false
                error = null
            }
            AidenMacSpeechLoadResult.Unsupported -> {
                speechStatus = null
                hostUnsupported = true
                error = null
            }
            AidenMacSpeechLoadResult.Failed -> error = AidenMacTranscriptionError.LOAD_FAILED
            AidenMacSpeechLoadResult.Stale -> Unit
        }
        if (coordinator.holdsReadAuthority(activeClient, activeInstance)) {
            isLoading = false
            isPullRefreshing = false
        }
    }

    val hasActiveDownload = speechStatus?.models.orEmpty().any { it.download?.status == "downloading" }
    LaunchedEffect(hasActiveDownload, client, instanceId) {
        val activeClient = client
        val activeInstance = instanceId
        if (!hasActiveDownload || activeClient == null || activeInstance == null) return@LaunchedEffect
        while (isActive && hasActiveDownload) {
            delay(1_000)
            if (coordinator.holdsReadAuthority(activeClient, activeInstance)) {
                reloadToken += 1
            }
        }
    }

    fun runAction(block: suspend (AidenRemoteClient) -> AidenSpeechStatus) {
        val activeClient = client ?: return
        val activeInstance = instanceId ?: return
        if (actionInFlight || !coordinator.holdsReadAuthority(activeClient, activeInstance)) return
        actionInFlight = true
        error = null
        scope.launch {
            try {
                val result = block(activeClient)
                if (coordinator.holdsReadAuthority(activeClient, activeInstance)) {
                    speechStatus = result
                    hostUnsupported = false
                    error = null
                }
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (failure: Exception) {
                if (coordinator.holdsReadAuthority(activeClient, activeInstance)) {
                    if (isSpeechUnsupported(failure)) {
                        speechStatus = null
                        hostUnsupported = true
                        error = null
                    } else {
                        error = AidenMacTranscriptionError.ACTION_FAILED
                    }
                }
            } finally {
                actionInFlight = false
            }
        }
    }

    val availability = AidenMacTranscriptionAvailability.resolve(
        connected = connected,
        hasTranscriptionCapability = hasCapability,
        speechUnsupported = hostUnsupported
    )
    val models = availability.models(speechStatus)
    val selectedModelId = availability.selectedModelId(speechStatus)
    val errorText = error?.let {
        stringResource(
            if (it == AidenMacTranscriptionError.LOAD_FAILED) {
                R.string.settings_parity_mac_transcription_error_load
            } else {
                R.string.settings_parity_mac_transcription_error_action
            }
        )
    }
    val loadingLabel = stringResource(R.string.settings_parity_mac_transcription_loading)
    val palette = AidenTheme.palette
    val showsUp = LocalAidenShowsUpNavigation.current
    val scrollBehavior = TopAppBarDefaults.exitUntilCollapsedScrollBehavior()
    val layoutDirection = LocalLayoutDirection.current

    Scaffold(
        modifier = Modifier.nestedScroll(scrollBehavior.nestedScrollConnection),
        containerColor = AidenSettingsDefaults.screenColor,
        contentWindowInsets = ScaffoldDefaults.contentWindowInsets,
        topBar = {
            LargeTopAppBar(
                title = {
                    Text(
                        text = stringResource(R.string.settings_parity_mac_transcription_title),
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis
                    )
                },
                navigationIcon = {
                    if (showsUp) {
                        IconButton(onClick = onNavigateBack) {
                            Icon(
                                imageVector = Icons.AutoMirrored.Filled.ArrowBack,
                                contentDescription = stringResource(R.string.action_back)
                            )
                        }
                    }
                },
                scrollBehavior = scrollBehavior,
                colors = TopAppBarDefaults.topAppBarColors(
                    containerColor = AidenSettingsDefaults.screenColor,
                    scrolledContainerColor = MaterialTheme.colorScheme.surfaceContainer,
                    titleContentColor = palette.foreground,
                    navigationIconContentColor = palette.foreground,
                    actionIconContentColor = palette.foreground
                )
            )
        }
    ) { padding ->
        PullToRefreshBox(
            isRefreshing = isPullRefreshing,
            onRefresh = {
                if (connected && hasCapability) {
                    haptics.selection()
                    isPullRefreshing = true
                    error = null
                    reloadToken += 1
                }
            },
            modifier = Modifier
                .fillMaxSize()
                .padding(top = padding.calculateTopPadding())
        ) {
            LazyColumn(
                modifier = Modifier
                    .fillMaxSize()
                    .consumeWindowInsets(padding)
                    .imePadding()
                    .testTag(AidenSettingsListTag),
                contentPadding = PaddingValues(
                    start = padding.calculateStartPadding(layoutDirection) + AidenSettingsDefaults.Gutter,
                    end = padding.calculateEndPadding(layoutDirection) + AidenSettingsDefaults.Gutter,
                    top = 8.dp,
                    bottom = padding.calculateBottomPadding() + AidenSettingsDefaults.GroupSpacing
                ),
                verticalArrangement = Arrangement.spacedBy(AidenSettingsDefaults.GroupSpacing)
            ) {
        item(key = "mac") {
            AidenSettingsGroup(
                title = stringResource(R.string.settings_parity_mac_transcription_group),
                footer = stringResource(R.string.settings_parity_mac_transcription_privacy_footer)
            ) {
                row {
                    AidenSettingsValueRow(
                        headline = stringResource(R.string.settings_parity_mac_transcription_status),
                        value = stringResource(
                            when (availability) {
                                AidenMacTranscriptionAvailability.ONLINE ->
                                    R.string.settings_parity_mac_transcription_status_available
                                AidenMacTranscriptionAvailability.OFFLINE ->
                                    R.string.settings_parity_mac_transcription_status_offline
                                AidenMacTranscriptionAvailability.NOT_SUPPORTED ->
                                    R.string.settings_parity_mac_transcription_status_not_supported
                            }
                        ),
                        leadingIcon = Icons.Outlined.GraphicEq
                    )
                }
                when (availability) {
                    AidenMacTranscriptionAvailability.OFFLINE -> row(dividerInset = AidenSettingsDefaults.DividerInset) {
                        AidenSettingsMessageRow(stringResource(R.string.settings_parity_mac_transcription_offline_guidance))
                    }
                    AidenMacTranscriptionAvailability.NOT_SUPPORTED -> row(dividerInset = AidenSettingsDefaults.DividerInset) {
                        AidenSettingsMessageRow(stringResource(R.string.settings_parity_mac_transcription_not_supported_guidance))
                    }
                    AidenMacTranscriptionAvailability.ONLINE -> {
                        val status = speechStatus
                        if (status != null) {
                            row {
                                AidenSettingsValueRow(
                                    headline = stringResource(R.string.settings_parity_mac_transcription_engine),
                                    value = stringResource(
                                        if (status.engine.ready) {
                                            R.string.settings_parity_mac_transcription_engine_ready
                                        } else {
                                            R.string.settings_parity_mac_transcription_engine_unavailable
                                        }
                                    ),
                                    leadingIcon = Icons.Outlined.GraphicEq
                                )
                            }
                            status.engine.error?.let { engineError ->
                                row(dividerInset = AidenSettingsDefaults.DividerInset) {
                                    AidenMacTranscriptionErrorText(engineError)
                                }
                            }
                            if (models.isEmpty()) {
                                row(dividerInset = AidenSettingsDefaults.DividerInset) {
                                    AidenSettingsMessageRow(stringResource(R.string.settings_parity_mac_transcription_models_empty))
                                }
                            } else {
                                models.forEach { model ->
                                    row(dividerInset = AidenSettingsDefaults.DividerInset) {
                                        AidenMacSpeechModelRow(
                                            model = model,
                                            selectedModelId = selectedModelId,
                                            enabled = !actionInFlight,
                                            onSelect = {
                                                runAction { activeClient -> activeClient.selectSpeechModel(model.id) }
                                            },
                                            onDownload = {
                                                runAction { activeClient -> activeClient.downloadSpeechModel(model.id) }
                                            },
                                            onCancel = {
                                                runAction { activeClient -> activeClient.cancelSpeechModelDownload(model.id) }
                                            }
                                        )
                                    }
                                }
                            }
                        } else if (isLoading || error == null) {
                            repeat(2) {
                                row(dividerInset = AidenSettingsDefaults.DividerInset) {
                                    AidenSettingsSkeletonRow(
                                        leading = false,
                                        modifier = Modifier.semantics(mergeDescendants = true) {
                                            contentDescription = loadingLabel
                                        }
                                    )
                                }
                            }
                        }
                    }
                }
            }
        }
        if (errorText != null) {
            item(key = "error") {
                AidenSettingsGroup(title = null) {
                    row(dividerInset = AidenSettingsDefaults.DividerInset) {
                        AidenMacTranscriptionErrorText(errorText)
                    }
                    row(dividerInset = AidenSettingsDefaults.DividerInset) {
                        val interactionSource = remember { MutableInteractionSource() }
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            modifier = Modifier
                                .fillMaxWidth()
                                .heightIn(min = 56.dp)
                                .aidenSettingsFocusRing(interactionSource)
                                .clickable(
                                    interactionSource = interactionSource,
                                    indication = ripple(),
                                    role = Role.Button
                                ) {
                                    haptics.selection()
                                    error = null
                                    reloadToken += 1
                                }
                                .padding(horizontal = 16.dp)
                        ) {
                            Icon(
                                imageVector = Icons.Outlined.Refresh,
                                contentDescription = null,
                                tint = AidenTheme.palette.foreground
                            )
                            Text(
                                text = stringResource(R.string.settings_parity_retry),
                                style = MaterialTheme.typography.bodyLarge,
                                color = AidenTheme.palette.foreground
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

private suspend fun loadMacSpeechStatus(
    coordinator: AidenRemoteCoordinator,
    client: AidenRemoteClient,
    instanceId: String
): AidenMacSpeechLoadResult = try {
    val status = client.speechStatus()
    if (!coordinator.holdsReadAuthority(client, instanceId)) {
        AidenMacSpeechLoadResult.Stale
    } else {
        AidenMacSpeechLoadResult.Loaded(status)
    }
} catch (cancelled: CancellationException) {
    throw cancelled
} catch (failure: Exception) {
    if (!coordinator.holdsReadAuthority(client, instanceId)) {
        AidenMacSpeechLoadResult.Stale
    } else if (isSpeechUnsupported(failure)) {
        AidenMacSpeechLoadResult.Unsupported
    } else {
        AidenMacSpeechLoadResult.Failed
    }
}

private fun isSpeechUnsupported(error: Throwable): Boolean {
    val server = error as? AidenRemoteClientException.Server ?: return false
    return server.statusCode == 404 || (server.statusCode == 403 && !server.isCredentialRevoked)
}

@Composable
private fun AidenMacTranscriptionErrorText(text: String) {
    Text(
        text = text,
        style = MaterialTheme.typography.bodySmall,
        color = AidenTheme.palette.dangerText,
        modifier = Modifier
            .fillMaxWidth()
            .heightIn(min = 32.dp)
            .padding(horizontal = 16.dp, vertical = 8.dp)
    )
}

@Composable
private fun AidenMacSpeechModelRow(
    model: AidenSpeechModel,
    selectedModelId: String?,
    enabled: Boolean,
    onSelect: () -> Unit,
    onDownload: () -> Unit,
    onCancel: () -> Unit
) {
    val palette = AidenTheme.palette
    val buttonColors = ButtonDefaults.textButtonColors(contentColor = palette.accentText)
    val download = model.download?.takeIf { it.status == "downloading" }
    AidenSettingsListItem(
        headline = model.name,
        modifier = Modifier,
        leading = null,
        supporting = {
            Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                Text(
                    text = stringResource(
                        R.string.settings_parity_mac_transcription_model_meta,
                        model.sizeLabel,
                        model.languagesLabel
                    )
                )
                if (download != null) {
                    LinearProgressIndicator(
                        progress = { download.percentage.coerceIn(0, 100) / 100f },
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(vertical = 4.dp)
                    )
                    Text(
                        if (download.phase == "extract") {
                            stringResource(R.string.settings_parity_mac_transcription_installing)
                        } else {
                            stringResource(R.string.settings_parity_mac_transcription_downloading, download.percentage)
                        }
                    )
                }
                Text(model.description)
                model.download?.error?.let { Text(it, color = palette.dangerText) }
            }
        },
        trailing = {
            when {
                download != null -> TextButton(
                    onClick = onCancel,
                    enabled = enabled,
                    shape = AidenShape.Button,
                    contentPadding = AidenButtonDefaults.TextContentPadding,
                    colors = buttonColors
                ) {
                    Text(stringResource(R.string.action_cancel))
                }
                model.installed && selectedModelId == model.id -> Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(4.dp)
                ) {
                    Icon(
                        imageVector = Icons.Default.Check,
                        contentDescription = null,
                        tint = palette.accentText,
                        modifier = Modifier.size(18.dp)
                    )
                    Text(
                        text = stringResource(R.string.settings_parity_mac_transcription_selected),
                        style = MaterialTheme.typography.labelLarge,
                        color = palette.accentText
                    )
                }
                model.installed -> TextButton(
                    onClick = onSelect,
                    enabled = enabled,
                    shape = AidenShape.Button,
                    contentPadding = AidenButtonDefaults.TextContentPadding,
                    colors = buttonColors
                ) {
                    Text(stringResource(R.string.settings_parity_mac_transcription_use))
                }
                else -> TextButton(
                    onClick = onDownload,
                    enabled = enabled,
                    shape = AidenShape.Button,
                    contentPadding = AidenButtonDefaults.TextContentPadding,
                    colors = buttonColors
                ) {
                    Icon(
                        imageVector = Icons.Outlined.Download,
                        contentDescription = null,
                        modifier = Modifier.size(18.dp)
                    )
                    Text(
                        text = stringResource(R.string.settings_parity_mac_transcription_download),
                        modifier = Modifier.padding(start = 4.dp)
                    )
                }
            }
        }
    )
}
