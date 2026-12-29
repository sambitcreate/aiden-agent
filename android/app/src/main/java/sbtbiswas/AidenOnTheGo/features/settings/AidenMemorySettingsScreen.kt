package sbtbiswas.AidenOnTheGo.features.settings

import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Refresh
import androidx.compose.material.icons.outlined.SdStorage
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.ripple
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.features.remote.AidenRemoteCoordinator
import sbtbiswas.AidenOnTheGo.models.AidenMemorySettings
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteClient
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteClientException
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteErrorCode
import sbtbiswas.AidenOnTheGo.ui.theme.AidenSkeletonBlock
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.LocalAidenHaptics
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion

/** The memory switch's route on the paired computer. */
interface AidenMemorySettingsTransport {
    suspend fun memorySettings(): AidenMemorySettings
    suspend fun updateMemorySettings(revision: String, enabled: Boolean): AidenMemorySettings
}

class AidenRemoteMemorySettingsTransport(
    private val client: AidenRemoteClient
) : AidenMemorySettingsTransport {
    override suspend fun memorySettings(): AidenMemorySettings = client.memorySettings()

    override suspend fun updateMemorySettings(revision: String, enabled: Boolean): AidenMemorySettings =
        client.updateMemorySettings(revision, enabled)
}

enum class AidenMemorySettingsFailure {
    OFFLINE,
    UNSUPPORTED,
    REVOKED,
    SAVE_FAILED,
    CONFLICT
}

data class AidenMemorySettingsUiState(
    val settings: AidenMemorySettings? = null,
    /** The value being saved, shown in place of [settings] until the computer answers. */
    val pendingEnabled: Boolean? = null,
    val isLoading: Boolean = false,
    val failure: AidenMemorySettingsFailure? = null
) {
    /** What the switch shows: the value being saved, else the computer's, else null while loading. */
    val isOn: Boolean? get() = pendingEnabled ?: settings?.enabled

    val isSaving: Boolean get() = pendingEnabled != null
}

/**
 * Settings → Memory. It belongs to one computer at a time: another computer starts from the
 * loading switch, and the same one keeps its value on screen while it is read again. A flip
 * shows at once and is saved on a scope the page doesn't own, so leaving Settings never cancels
 * it; only the computer's refusal puts the switch back. A `revision_conflict` asks the computer
 * what it holds rather than overwriting a change made elsewhere.
 */
class AidenMemorySettingsController(
    saveScope: CoroutineScope? = null,
    private val onSaved: ((AidenMemorySettings) -> Unit)? = null
) {
    private val ownsScope = saveScope == null
    private val scope = saveScope ?: CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)

    private val _state = MutableStateFlow(AidenMemorySettingsUiState())
    val state: StateFlow<AidenMemorySettingsUiState> = _state.asStateFlow()

    private var computerId: String? = null
    private var hasComputer = false
    private var computerGeneration = 0L
    private var writeGeneration = 0L
    private var lastComputerId: String? = null
    private var lastTransport: AidenMemorySettingsTransport? = null
    private var lastHoldsAuthority: () -> Boolean = { true }

    fun close() {
        if (ownsScope) scope.cancel()
    }

    /**
     * Reads [computerId]'s switch. Without a transport the computer can't be asked. A response
     * that arrives after the computer changed or after [holdsAuthority] rejected it is dropped.
     */
    suspend fun load(
        computerId: String?,
        transport: AidenMemorySettingsTransport?,
        holdsAuthority: () -> Boolean = { true }
    ) {
        lastComputerId = computerId
        lastTransport = transport
        lastHoldsAuthority = holdsAuthority
        adopt(computerId)
        val computer = computerGeneration
        val writes = writeGeneration
        if (transport == null) {
            if (_state.value.settings == null) {
                _state.update { it.copy(isLoading = false, failure = AidenMemorySettingsFailure.OFFLINE) }
            } else {
                _state.update { it.copy(isLoading = false) }
            }
            return
        }
        if (!holdsAuthority()) return
        _state.update { it.copy(isLoading = it.settings == null, failure = null) }
        val loaded = try {
            transport.memorySettings()
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (error: Exception) {
            if (computer == computerGeneration) {
                if (holdsAuthority()) {
                    _state.update { state ->
                        if (state.settings == null) {
                            state.copy(isLoading = false, failure = classifyLoadFailure(error))
                        } else {
                            state.copy(isLoading = false)
                        }
                    }
                } else {
                    _state.update { it.copy(isLoading = false) }
                }
            }
            return
        }
        if (computer != computerGeneration) return
        if (!holdsAuthority()) {
            _state.update { it.copy(isLoading = false) }
            return
        }
        _state.update { state ->
            if (writes == writeGeneration && state.pendingEnabled == null) {
                state.copy(settings = loaded, isLoading = false, failure = null)
            } else {
                state.copy(isLoading = false)
            }
        }
    }

    /**
     * Flips the switch at once and saves it. Returns the save, or null when nothing was sent
     * (no value yet, a save already running, no change, or stale read authority).
     */
    fun setEnabled(
        enabled: Boolean,
        transport: AidenMemorySettingsTransport? = lastTransport
    ): Job? {
        val current = _state.value.settings ?: return null
        if (_state.value.pendingEnabled != null || current.enabled == enabled) return null
        val authority = lastHoldsAuthority
        if (!authority()) return null
        val activeTransport = transport
        if (activeTransport == null) {
            _state.update { it.copy(failure = AidenMemorySettingsFailure.OFFLINE) }
            return null
        }
        lastTransport = activeTransport
        _state.update { it.copy(pendingEnabled = enabled, failure = null) }
        writeGeneration += 1
        val computer = computerGeneration
        val writes = writeGeneration
        return scope.launch {
            save(enabled, current, computer, writes, authority, activeTransport)
        }
    }

    /** Reads the last computer again after a failure, retry, or offline reconnect. */
    fun retry(): Job? {
        val computer = lastComputerId
        val transport = lastTransport
        val authority = lastHoldsAuthority
        return scope.launch { load(computer, transport, authority) }
    }

    private suspend fun save(
        enabled: Boolean,
        current: AidenMemorySettings,
        computer: Long,
        writes: Long,
        authority: () -> Boolean,
        transport: AidenMemorySettingsTransport
    ) {
        try {
            val saved = transport.updateMemorySettings(current.revision, enabled)
            if (computer != computerGeneration || writes != writeGeneration) return
            if (!authority()) {
                _state.update { it.copy(settings = current, pendingEnabled = null) }
                return
            }
            _state.update { it.copy(settings = saved, pendingEnabled = null, failure = null) }
            onSaved?.invoke(saved)
        } catch (cancelled: CancellationException) {
            if (computer == computerGeneration && writes == writeGeneration) {
                _state.update { it.copy(settings = current, pendingEnabled = null) }
            }
            throw cancelled
        } catch (error: Exception) {
            if (computer != computerGeneration || writes != writeGeneration) return
            if (!authority()) {
                _state.update { it.copy(settings = current, pendingEnabled = null) }
                return
            }
            if (isRevisionConflict(error)) {
                val fresh = try {
                    transport.memorySettings()
                } catch (cancelled: CancellationException) {
                    if (computer == computerGeneration && writes == writeGeneration) {
                        _state.update { it.copy(settings = current, pendingEnabled = null) }
                    }
                    throw cancelled
                } catch (_: Exception) {
                    null
                }
                if (computer != computerGeneration || writes != writeGeneration) return
                if (!authority()) {
                    _state.update { it.copy(settings = current, pendingEnabled = null) }
                    return
                }
                if (fresh != null) {
                    _state.update { state ->
                        state.copy(settings = fresh, pendingEnabled = null, failure = null)
                    }
                    onSaved?.invoke(fresh)
                } else {
                    _state.update { state ->
                        state.copy(settings = current, pendingEnabled = null, failure = AidenMemorySettingsFailure.CONFLICT)
                    }
                }
            } else {
                _state.update {
                    it.copy(
                        settings = current,
                        pendingEnabled = null,
                        failure = classifySaveFailure(error)
                    )
                }
            }
        }
    }

    private fun adopt(id: String?) {
        if (hasComputer && id == computerId) return
        hasComputer = true
        computerId = id
        computerGeneration += 1
        writeGeneration += 1
        _state.value = AidenMemorySettingsUiState()
    }

    private fun isRevisionConflict(error: Throwable): Boolean {
        val server = error as? AidenRemoteClientException.Server ?: return false
        return server.statusCode == 409 || server.body.code == AidenRemoteErrorCode.REVISION_CONFLICT
    }

    private fun classifyLoadFailure(error: Throwable): AidenMemorySettingsFailure = when {
        error is AidenRemoteClientException.Server && error.isCredentialRevoked ->
            AidenMemorySettingsFailure.REVOKED
        error is AidenRemoteClientException.Server &&
            (error.statusCode == 404 || error.statusCode == 403 ||
                error.body.code == AidenRemoteErrorCode.CAPABILITY_DENIED) ->
            AidenMemorySettingsFailure.UNSUPPORTED
        else -> AidenMemorySettingsFailure.OFFLINE
    }

    private fun classifySaveFailure(error: Throwable): AidenMemorySettingsFailure = when {
        error is AidenRemoteClientException.Server && error.isCredentialRevoked ->
            AidenMemorySettingsFailure.REVOKED
        error is AidenRemoteClientException.Server &&
            (error.statusCode == 404 || error.statusCode == 403 ||
                error.body.code == AidenRemoteErrorCode.CAPABILITY_DENIED) ->
            AidenMemorySettingsFailure.UNSUPPORTED
        else -> AidenMemorySettingsFailure.SAVE_FAILED
    }
}

/** Wires Memory to the active coordinator client with stale-read authority checks. */
@Composable
fun AidenMemorySettingsScreen(
    coordinator: AidenRemoteCoordinator,
    controller: AidenMemorySettingsController,
    onNavigateBack: () -> Unit
) {
    val client by coordinator.client.collectAsStateWithLifecycle()
    val installations by coordinator.installationStore.installations.collectAsStateWithLifecycle()
    val activeId by coordinator.installationStore.activeInstallationId.collectAsStateWithLifecycle()
    val instanceId = installations.firstOrNull { it.id == activeId }?.instanceId
    val transport = remember(client) { client?.let(::AidenRemoteMemorySettingsTransport) }
    LaunchedEffect(instanceId, transport) {
        controller.load(instanceId, transport) {
            coordinator.holdsReadAuthority(client, instanceId)
        }
    }
    AidenMemorySettingsScreen(controller = controller, onNavigateBack = onNavigateBack)
}

@Composable
fun AidenMemorySettingsScreen(
    controller: AidenMemorySettingsController,
    onNavigateBack: () -> Unit
) {
    val state by controller.state.collectAsStateWithLifecycle()
    AidenMemorySettingsScreen(
        state = state,
        onToggle = { controller.setEnabled(it) },
        onRetry = { controller.retry() },
        onNavigateBack = onNavigateBack
    )
}

/** Settings → Memory: the single Remember across chats switch and its failure states. */
@Composable
fun AidenMemorySettingsScreen(
    state: AidenMemorySettingsUiState,
    onToggle: (Boolean) -> Unit,
    onRetry: () -> Unit,
    onNavigateBack: () -> Unit
) {
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    val failureText = when (state.failure) {
        AidenMemorySettingsFailure.OFFLINE -> stringResource(R.string.settings_parity_memory_failure_offline)
        AidenMemorySettingsFailure.UNSUPPORTED -> stringResource(R.string.settings_parity_memory_failure_unsupported)
        AidenMemorySettingsFailure.REVOKED -> stringResource(R.string.settings_parity_memory_failure_revoked)
        AidenMemorySettingsFailure.SAVE_FAILED -> stringResource(R.string.settings_parity_memory_failure_save)
        AidenMemorySettingsFailure.CONFLICT -> stringResource(R.string.settings_parity_memory_failure_conflict)
        null -> null
    }
    AidenSettingsScaffold(
        title = stringResource(R.string.settings_parity_memory_title),
        onNavigateBack = onNavigateBack
    ) {
        item(key = "memory") {
            AidenSettingsGroup(
                title = stringResource(R.string.settings_parity_memory_group),
                footer = stringResource(R.string.settings_parity_memory_footer)
            ) {
                when {
                    state.isOn != null -> row {
                        // AidenSettingsSwitchRow applies aidenSwitchColors() and the shared WCAG tokens.
                        AidenSettingsSwitchRow(
                            headline = stringResource(R.string.settings_parity_memory_remember),
                            supporting = stringResource(R.string.settings_parity_memory_remember_supporting),
                            checked = state.isOn,
                            enabled = !state.isSaving,
                            leadingIcon = Icons.Outlined.SdStorage,
                            onCheckedChange = { enabled ->
                                haptics.selection()
                                onToggle(enabled)
                            }
                        )
                    }
                    state.failure == null -> row(dividerInset = 16.dp) { AidenMemoryLoadingRow() }
                }
            }
        }
        if (failureText != null) {
            item(key = "error") {
                AidenSettingsGroup(title = null) {
                    row(dividerInset = 16.dp) {
                        Text(
                            text = failureText,
                            style = MaterialTheme.typography.bodyMedium,
                            color = palette.dangerText,
                            modifier = Modifier
                                .fillMaxWidth()
                                .heightIn(min = 56.dp)
                                .padding(horizontal = 16.dp, vertical = 16.dp)
                        )
                    }
                    row(dividerInset = 16.dp) {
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
                                    onRetry()
                                }
                                .padding(horizontal = 16.dp)
                        ) {
                            Icon(
                                imageVector = Icons.Outlined.Refresh,
                                contentDescription = null,
                                tint = palette.foreground
                            )
                            Text(
                                text = stringResource(R.string.settings_parity_retry),
                                style = MaterialTheme.typography.bodyLarge,
                                color = palette.foreground
                            )
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun AidenMemoryLoadingRow() {
    val reduceMotion = aidenReduceMotion()
    val loadingLabel = stringResource(R.string.settings_parity_memory_loading)
    val animate = !reduceMotion
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(16.dp),
        modifier = Modifier
            .fillMaxWidth()
            .heightIn(min = 56.dp)
            .padding(horizontal = 16.dp, vertical = 12.dp)
            .semantics(mergeDescendants = true) { contentDescription = loadingLabel }
    ) {
        AidenSkeletonBlock(
            modifier = Modifier.size(24.dp),
            width = 24.dp,
            height = 24.dp,
            animate = animate
        )
        Column(
            verticalArrangement = Arrangement.spacedBy(8.dp),
            modifier = Modifier.weight(1f)
        ) {
            AidenSkeletonBlock(width = 160.dp, height = 14.dp, animate = animate)
            AidenSkeletonBlock(width = 220.dp, height = 12.dp, animate = animate)
        }
        AidenSkeletonBlock(
            width = 52.dp,
            height = 32.dp,
            shape = CircleShape,
            animate = animate
        )
    }
}
