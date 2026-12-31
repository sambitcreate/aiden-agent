package sbtbiswas.AidenOnTheGo.features.remote

import android.content.Intent
import androidx.activity.compose.BackHandler
import androidx.annotation.StringRes
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.consumeWindowInsets
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material.icons.automirrored.outlined.OpenInNew
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.outlined.Add
import androidx.compose.material.icons.outlined.DeleteOutline
import androidx.compose.material.icons.outlined.Dns
import androidx.compose.material.icons.outlined.Download
import androidx.compose.material.icons.outlined.ErrorOutline
import androidx.compose.material.icons.outlined.Laptop
import androidx.compose.material.icons.outlined.Refresh
import androidx.compose.material.icons.outlined.Settings
import androidx.compose.material.icons.outlined.Share
import androidx.compose.material.icons.outlined.Terminal
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.ripple
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.config.AidenPalette
import sbtbiswas.AidenOnTheGo.features.settings.AidenSettingsDefaults
import sbtbiswas.AidenOnTheGo.features.settings.AidenSettingsGroup
import sbtbiswas.AidenOnTheGo.features.settings.AidenSettingsListItem
import sbtbiswas.AidenOnTheGo.features.settings.AidenSettingsMessageRow
import sbtbiswas.AidenOnTheGo.features.settings.AidenSettingsNavigationRow
import sbtbiswas.AidenOnTheGo.features.settings.AidenSettingsScaffold
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineArt
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineFinish
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineKind
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenKeepAwakeAccess
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenKeepAwakeRow
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenRemoteClientKeepAwakeTransport
import sbtbiswas.AidenOnTheGo.features.workspaces.aidenKeepAwakeDisabledReason
import sbtbiswas.AidenOnTheGo.models.AidenInstallation
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteClient
import sbtbiswas.AidenOnTheGo.persistence.AidenInstallationStore
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability
import sbtbiswas.AidenOnTheGo.ui.theme.AidenButtonDefaults
import sbtbiswas.AidenOnTheGo.ui.theme.AidenDialogConfirmButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenDialogDismissButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenMotion
import sbtbiswas.AidenOnTheGo.ui.theme.AidenShape
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenUi
import sbtbiswas.AidenOnTheGo.ui.theme.LocalAidenHaptics
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import sbtbiswas.AidenOnTheGo.ui.theme.tactilePress

/** Links for installing Aiden Agent on a computer, matching the iOS pairing flow. */
object AidenDesktopDownloadLinks {
    const val MAC = "https://chatwithaiden.com/"
    const val LINUX = "https://github.com/sambitcreate/aiden-agent"
    const val SERVER = "https://github.com/sambitcreate/aiden-agent"
}

/**
 * Paired desktops as one radio group of settings rows: tapping a row makes it active, the
 * active one carries a check and "Active", and removal asks for confirmation first.
 */
@Composable
fun AidenInstallationsScreen(
    coordinator: AidenRemoteCoordinator,
    installationStore: AidenInstallationStore,
    onPairDesktop: () -> Unit,
    onNavigateBack: () -> Unit
) {
    val haptics = LocalAidenHaptics.current
    val installations by installationStore.installations.collectAsStateWithLifecycle()
    val activeId by installationStore.activeInstallationId.collectAsStateWithLifecycle()
    val activeInstallation = installations.firstOrNull { it.id == activeId }
    val client by coordinator.client.collectAsStateWithLifecycle()
    val connectionState by coordinator.connectionState.collectAsStateWithLifecycle()
    val serverInfo by coordinator.serverInfo.collectAsStateWithLifecycle()
    val isOnline = connectionState == AidenConnectionState.CONNECTED && client != null
    val host = serverInfo?.host
    val canReadSchedules = activeInstallation?.hasNegotiatedAccess(AidenRemoteCapability.SCHEDULE_READ) == true
    val canWriteSchedules = activeInstallation?.hasNegotiatedAccess(AidenRemoteCapability.SCHEDULE_WRITE) == true
    val activeClient = client
    val keepAwakeTransport = remember(activeClient, isOnline, host, canReadSchedules) {
        if (activeClient != null && AidenKeepAwakeAccess.canAsk(host, isOnline, canReadSchedules)) {
            AidenRemoteClientKeepAwakeTransport(activeClient)
        } else {
            null
        }
    }
    val keepAwake = remember(coordinator, activeInstallation?.instanceId, activeInstallation?.deviceId) {
        coordinator.keepAwakeController()
    }
    val keepAwakeState by keepAwake.state.collectAsStateWithLifecycle()
    val canChangeKeepAwake = AidenKeepAwakeAccess.canChange(host, isOnline, canReadSchedules, canWriteSchedules)
    val keepAwakeDisabledReason = aidenKeepAwakeDisabledReason(isOnline, canChangeKeepAwake)
    var pendingRemoval by remember { mutableStateOf<AidenInstallation?>(null) }

    LaunchedEffect(
        keepAwake,
        activeInstallation?.instanceId,
        activeInstallation?.deviceId,
        isOnline,
        host,
        canReadSchedules,
        keepAwakeTransport
    ) {
        // Offline keeps what was read; only a reachable computer is asked again.
        if (isOnline || keepAwake.current.status == null) {
            keepAwake.load(
                computerId = activeInstallation?.instanceId,
                deviceId = activeInstallation?.deviceId,
                transport = keepAwakeTransport
            )
        }
    }

    AidenSettingsScaffold(
        title = stringResource(R.string.installations_title),
        onNavigateBack = onNavigateBack
    ) {
        item(key = "desktops") {
            AidenInstallationList(
                installations = installations,
                activeId = activeId,
                onActivate = { installation ->
                    if (installation.id != activeId) {
                        installationStore.setActiveInstallation(installation.id)
                        coordinator.refreshClient()
                    }
                },
                onRemove = { pendingRemoval = it }
            )
        }
        if (keepAwakeState.showsRow) {
            item(key = "keep-awake") {
                AidenSettingsGroup(title = null) {
                    row {
                        AidenKeepAwakeRow(
                            state = keepAwakeState,
                            onEnabledChange = { enabled ->
                                haptics.selection()
                                keepAwake.setEnabled(enabled, keepAwakeTransport)
                            },
                            enabled = canChangeKeepAwake,
                            disabledReason = keepAwakeDisabledReason
                        )
                    }
                }
            }
        }
        item(key = "pair") {
            AidenSettingsGroup(title = null) {
                row {
                    AidenSettingsNavigationRow(
                        headline = stringResource(R.string.installations_pair),
                        supporting = stringResource(R.string.installations_pair_supporting),
                        leadingIcon = Icons.Outlined.Add,
                        onClick = onPairDesktop
                    )
                }
            }
        }
    }

    pendingRemoval?.let { installation ->
        AidenRemoveInstallationDialog(
            installation = installation,
            onConfirm = {
                coordinator.removeInstallation(installation.id)
                pendingRemoval = null
            },
            onDismiss = { pendingRemoval = null }
        )
    }
}

@Composable
internal fun AidenInstallationList(
    installations: List<AidenInstallation>,
    activeId: String?,
    onActivate: (AidenInstallation) -> Unit,
    onRemove: (AidenInstallation) -> Unit
) {
    val palette = AidenTheme.palette
    AidenSettingsGroup(
        title = stringResource(R.string.installations_group),
        selectableGroup = true
    ) {
        if (installations.isEmpty()) {
            row(dividerInset = AidenSettingsDefaults.DividerInset) {
                AidenSettingsMessageRow(stringResource(R.string.installations_empty))
            }
        }
        installations.forEach { installation ->
            row {
                val isActive = installation.id == activeId
                val removeLabel = stringResource(R.string.installations_remove, installation.name)
                AidenSettingsListItem(
                    headline = installation.name,
                    modifier = Modifier.selectable(
                        selected = isActive,
                        role = Role.RadioButton,
                        onClick = { onActivate(installation) }
                    ),
                    supporting = {
                        Text(
                            if (isActive) stringResource(R.string.installations_active_endpoint, installation.endpoint)
                            else installation.endpoint
                        )
                    },
                    leading = {
                        AidenMachineArt(
                            kind = AidenMachineKind.inferredFromDisplayName(installation.name),
                            finish = if (isActive) AidenMachineFinish.BLUE else AidenMachineFinish.SILVER,
                            modifier = Modifier.size(26.dp)
                        )
                    },
                    trailing = {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            if (isActive) Icon(Icons.Default.Check, contentDescription = null, tint = palette.accent)
                            IconButton(onClick = { onRemove(installation) }) {
                                Icon(Icons.Outlined.DeleteOutline, contentDescription = removeLabel, tint = palette.dangerText)
                            }
                        }
                    }
                )
            }
        }
    }
}

@Composable
private fun AidenRemoveInstallationDialog(
    installation: AidenInstallation,
    onConfirm: () -> Unit,
    onDismiss: () -> Unit
) {
    val palette = AidenTheme.palette
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(stringResource(R.string.installations_remove_title, installation.name)) },
        text = { Text(stringResource(R.string.installations_remove_body)) },
        confirmButton = {
            AidenDialogConfirmButton(text = stringResource(R.string.action_remove), destructive = true, onClick = onConfirm)
        },
        dismissButton = { AidenDialogDismissButton(text = stringResource(R.string.action_cancel), onClick = onDismiss) },
        shape = AidenShape.Dialog,
        containerColor = MaterialTheme.colorScheme.surfaceContainerHigh,
        titleContentColor = palette.foreground,
        textContentColor = palette.secondary
    )
}

/**
 * Pairs a desktop: compact header with the machine illustration and download guidance,
 * QR scanning or a setup-code fallback, and the desktop steps below. The first-run variant
 * has no back action because there is nowhere to go back to. Pairing never shows a
 * spinner: the action disables and its label changes.
 *
 * When an [installationStore] is given and it still lists desktops (for example one whose
 * credential is missing), they stay switchable and removable above the pairing steps.
 *
 * [onOpenSettings] opens the device's Settings/Appearance before pairing, matching iOS.
 */
@Composable
fun AidenPairDesktopScreen(
    coordinator: AidenRemoteCoordinator,
    firstRun: Boolean,
    onPaired: () -> Unit,
    onNavigateBack: (() -> Unit)?,
    installationStore: AidenInstallationStore? = null,
    onOpenSettings: (() -> Unit)? = null
) {
    val installations = installationStore?.installations?.collectAsStateWithLifecycle()?.value.orEmpty()
    val activeId = installationStore?.activeInstallationId?.collectAsStateWithLifecycle()?.value
    var pendingRemoval by remember { mutableStateOf<AidenInstallation?>(null) }
    var showDownloadDialog by rememberSaveable { mutableStateOf(false) }
    val scope = rememberCoroutineScope()
    var isPairing by remember { mutableStateOf(false) }
    var errorMessage by remember { mutableStateOf<String?>(null) }
    val haptics = LocalAidenHaptics.current
    val fallbackError = stringResource(R.string.pairing_failed)
    val unverifiedSetupCodeError = stringResource(R.string.pairing_desktop_unverified)
    val unverifiedQrError = stringResource(R.string.pairing_desktop_unverified_qr)

    fun pair(unverifiedError: String, block: suspend () -> Unit, onFailure: () -> Unit = {}) {
        if (isPairing) return
        isPairing = true
        errorMessage = null
        scope.launch {
            try {
                block()
                haptics.success()
                onPaired()
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (error: Exception) {
                errorMessage = if (aidenPairingFailedTlsVerification(error)) unverifiedError else error.message ?: fallbackError
                haptics.error()
                onFailure()
            } finally {
                isPairing = false
            }
        }
    }
    BackHandler(enabled = isPairing && onNavigateBack != null) {}

    Scaffold(
        modifier = Modifier.fillMaxSize(),
        containerColor = AidenSettingsDefaults.screenColor,
        topBar = {
            AidenPairingTopBar(
                title = stringResource(if (firstRun) R.string.pairing_first_run_title else R.string.pairing_title),
                onBack = onNavigateBack?.let { back -> { if (!isPairing) back() } },
                backEnabled = !isPairing,
                onOpenSettings = onOpenSettings
            )
        }
    ) { padding ->
        Box(Modifier.fillMaxSize(), contentAlignment = Alignment.TopCenter) {
            Column(
                modifier = Modifier
                    .widthIn(max = 680.dp)
                    .fillMaxWidth()
                    .fillMaxHeight()
                    .padding(padding)
                    .consumeWindowInsets(padding)
                    .imePadding()
                    .verticalScroll(rememberScrollState())
                    .padding(horizontal = 16.dp)
                    .padding(top = 8.dp, bottom = 32.dp),
                verticalArrangement = Arrangement.spacedBy(16.dp)
            ) {
                AidenPairingHeader(
                    firstRun = firstRun,
                    onDownload = { showDownloadDialog = true }
                )
                if (installations.isNotEmpty() && installationStore != null) {
                    AidenInstallationList(
                        installations = installations,
                        activeId = activeId,
                        onActivate = { installation ->
                            installationStore.setActiveInstallation(installation.id)
                            coordinator.refreshClient()
                        },
                        onRemove = { pendingRemoval = it }
                    )
                }
                AidenPairingMethods(
                    isPairing = isPairing,
                    errorMessage = errorMessage,
                    onClearError = { errorMessage = null },
                    onScanned = { scanned, onFailure ->
                        pair(unverifiedQrError, {
                            val payload = AidenRemoteClient.decodePairingPayload(scanned.trim())
                            coordinator.pairWithQRCode(payload)
                        }, onFailure = onFailure)
                    },
                    onManualCode = { code, endpoint -> pair(unverifiedSetupCodeError, { coordinator.pairWithManualCode(code, endpoint) }) }
                )
                AidenPairingSteps()
            }
        }
    }

    if (showDownloadDialog) {
        AidenGetAidenDialog(onDismiss = { showDownloadDialog = false })
    }

    pendingRemoval?.let { installation ->
        AidenRemoveInstallationDialog(
            installation = installation,
            onConfirm = {
                coordinator.removeInstallation(installation.id)
                pendingRemoval = null
            },
            onDismiss = { pendingRemoval = null }
        )
    }
}

@Composable
private fun AidenPairingTopBar(
    title: String,
    onBack: (() -> Unit)?,
    backEnabled: Boolean,
    onOpenSettings: (() -> Unit)?
) {
    val palette = AidenTheme.palette
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .statusBarsPadding()
            .heightIn(min = 56.dp)
            .padding(horizontal = 4.dp),
        verticalAlignment = Alignment.CenterVertically
    ) {
        if (onBack != null) {
            IconButton(onClick = onBack, enabled = backEnabled) {
                Icon(
                    imageVector = Icons.AutoMirrored.Filled.ArrowBack,
                    contentDescription = stringResource(R.string.action_back),
                    tint = palette.foreground
                )
            }
        } else {
            Spacer(Modifier.width(12.dp))
        }
        Text(
            text = title,
            style = MaterialTheme.typography.titleLarge,
            color = palette.foreground,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier
                .weight(1f)
                .padding(start = if (onBack == null) 4.dp else 0.dp)
        )
        if (onOpenSettings != null) {
            IconButton(onClick = onOpenSettings) {
                Icon(
                    imageVector = Icons.Outlined.Settings,
                    contentDescription = stringResource(R.string.settings_title),
                    tint = palette.foreground
                )
            }
        } else {
            Spacer(Modifier.width(4.dp))
        }
    }
}

@Composable
private fun AidenPairingHeader(
    firstRun: Boolean,
    onDownload: () -> Unit
) {
    val palette = AidenTheme.palette
    Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(14.dp)
        ) {
            Surface(
                shape = MaterialTheme.shapes.large,
                color = palette.raised,
                border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant),
                modifier = Modifier.size(80.dp)
            ) {
                Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                    AidenMachineArt(
                        kind = AidenMachineKind.MACBOOK,
                        finish = AidenMachineFinish.BLUE,
                        modifier = Modifier.size(56.dp)
                    )
                }
            }
            Column(
                modifier = Modifier.weight(1f),
                verticalArrangement = Arrangement.spacedBy(4.dp)
            ) {
                Text(
                    text = stringResource(if (firstRun) R.string.pairing_hero_first_run_title else R.string.pairing_hero_add_title),
                    style = MaterialTheme.typography.headlineSmall,
                    fontWeight = FontWeight.SemiBold,
                    color = palette.foreground
                )
                Text(
                    text = stringResource(R.string.pairing_hero_body),
                    style = MaterialTheme.typography.bodyMedium,
                    color = palette.secondary
                )
            }
        }
        Surface(
            onClick = onDownload,
            shape = MaterialTheme.shapes.large,
            color = palette.raised,
            border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant),
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(min = 56.dp)
        ) {
            Row(
                modifier = Modifier.padding(horizontal = 14.dp, vertical = 11.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp)
            ) {
                Box(
                    modifier = Modifier
                        .size(36.dp)
                        .clip(MaterialTheme.shapes.medium)
                        .background(palette.accent.copy(alpha = 0.12f)),
                    contentAlignment = Alignment.Center
                ) {
                    Icon(
                        imageVector = Icons.Outlined.Download,
                        contentDescription = null,
                        tint = palette.accent,
                        modifier = Modifier.size(19.dp)
                    )
                }
                Column(
                    modifier = Modifier.weight(1f),
                    verticalArrangement = Arrangement.spacedBy(2.dp)
                ) {
                    Text(
                        text = stringResource(R.string.pairing_download_title),
                        style = MaterialTheme.typography.bodyMedium,
                        fontWeight = FontWeight.Medium,
                        color = palette.foreground
                    )
                    Text(
                        text = stringResource(R.string.pairing_download_subtitle),
                        style = MaterialTheme.typography.bodySmall,
                        color = palette.secondary
                    )
                }
                Icon(
                    imageVector = Icons.AutoMirrored.Filled.KeyboardArrowRight,
                    contentDescription = null,
                    tint = palette.secondary.copy(alpha = 0.75f),
                    modifier = Modifier.size(20.dp)
                )
            }
        }
    }
}

private data class AidenDownloadLink(
    @param:StringRes val titleRes: Int,
    @param:StringRes val subtitleRes: Int,
    val icon: ImageVector,
    val url: String
)

@Composable
private fun AidenGetAidenDialog(onDismiss: () -> Unit) {
    val palette = AidenTheme.palette
    val context = LocalContext.current
    val uriHandler = LocalUriHandler.current
    val links = listOf(
        AidenDownloadLink(
            titleRes = R.string.pairing_download_mac_title,
            subtitleRes = R.string.pairing_download_mac_subtitle,
            icon = Icons.Outlined.Laptop,
            url = AidenDesktopDownloadLinks.MAC
        ),
        AidenDownloadLink(
            titleRes = R.string.pairing_download_linux_title,
            subtitleRes = R.string.pairing_download_linux_subtitle,
            icon = Icons.Outlined.Terminal,
            url = AidenDesktopDownloadLinks.LINUX
        ),
        AidenDownloadLink(
            titleRes = R.string.pairing_download_server_title,
            subtitleRes = R.string.pairing_download_server_subtitle,
            icon = Icons.Outlined.Dns,
            url = AidenDesktopDownloadLinks.SERVER
        )
    )
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(stringResource(R.string.pairing_download_dialog_title)) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                Text(
                    text = stringResource(R.string.pairing_download_dialog_body),
                    style = MaterialTheme.typography.bodyMedium,
                    color = palette.secondary
                )
                Surface(
                    shape = MaterialTheme.shapes.large,
                    color = MaterialTheme.colorScheme.surfaceContainer,
                    modifier = Modifier.fillMaxWidth()
                ) {
                    Column {
                        links.forEachIndexed { index, link ->
                            if (index > 0) {
                                HorizontalDivider(
                                    color = MaterialTheme.colorScheme.outlineVariant,
                                    modifier = Modifier.padding(start = 44.dp)
                                )
                            }
                            val title = stringResource(link.titleRes)
                            val shareLabel = stringResource(R.string.pairing_share_link_cd, title)
                            Row(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .heightIn(min = 56.dp)
                                    .padding(start = 12.dp, end = 4.dp, top = 4.dp, bottom = 4.dp),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(4.dp)
                            ) {
                                Row(
                                    modifier = Modifier
                                        .weight(1f)
                                        .heightIn(min = 48.dp)
                                        .clip(MaterialTheme.shapes.medium)
                                        .clickable(role = Role.Button) {
                                            try {
                                                uriHandler.openUri(link.url)
                                            } catch (_: Exception) {
                                            }
                                        }
                                        .padding(end = 8.dp, top = 4.dp, bottom = 4.dp),
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(12.dp)
                                ) {
                                    Icon(
                                        imageVector = link.icon,
                                        contentDescription = null,
                                        tint = palette.foreground,
                                        modifier = Modifier.size(20.dp)
                                    )
                                    Column(
                                        modifier = Modifier.weight(1f),
                                        verticalArrangement = Arrangement.spacedBy(1.dp)
                                    ) {
                                        Text(
                                            text = title,
                                            style = MaterialTheme.typography.bodyMedium,
                                            fontWeight = FontWeight.Medium,
                                            color = palette.foreground
                                        )
                                        Text(
                                            text = stringResource(link.subtitleRes),
                                            style = MaterialTheme.typography.bodySmall,
                                            color = palette.secondary,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis
                                        )
                                    }
                                    Icon(
                                        imageVector = Icons.AutoMirrored.Outlined.OpenInNew,
                                        contentDescription = null,
                                        tint = palette.secondary,
                                        modifier = Modifier.size(16.dp)
                                    )
                                }
                                IconButton(
                                    onClick = {
                                        val shareIntent = Intent(Intent.ACTION_SEND).apply {
                                            type = "text/plain"
                                            putExtra(Intent.EXTRA_SUBJECT, title)
                                            putExtra(Intent.EXTRA_TEXT, link.url)
                                        }
                                        runCatching {
                                            context.startActivity(Intent.createChooser(shareIntent, shareLabel))
                                        }
                                    }
                                ) {
                                    Box(
                                        modifier = Modifier
                                            .size(32.dp)
                                            .clip(CircleShape)
                                            .background(palette.sidebar),
                                        contentAlignment = Alignment.Center
                                    ) {
                                        Icon(
                                            imageVector = Icons.Outlined.Share,
                                            contentDescription = shareLabel,
                                            tint = palette.foreground,
                                            modifier = Modifier.size(16.dp)
                                        )
                                    }
                                }
                            }
                        }
                    }
                }
                Text(
                    text = stringResource(R.string.pairing_download_after_install),
                    style = MaterialTheme.typography.bodySmall,
                    color = palette.secondary
                )
            }
        },
        confirmButton = {
            AidenDialogDismissButton(text = stringResource(R.string.action_done), onClick = onDismiss)
        },
        shape = AidenShape.Dialog,
        containerColor = MaterialTheme.colorScheme.surfaceContainerHigh,
        titleContentColor = palette.foreground,
        textContentColor = palette.secondary
    )
}

/**
 * The desktop's certificate didn't verify. With a typed setup code, its QR code carries the trust
 * the phone needs; with a QR code, the window is stale or the desktop's certificate changed.
 */
internal fun aidenPairingFailedTlsVerification(error: Throwable): Boolean =
    generateSequence(error) { it.cause.takeIf { cause -> cause !== it } }
        .take(8)
        .any { it is javax.net.ssl.SSLHandshakeException || it is javax.net.ssl.SSLPeerUnverifiedException }

@Composable
private fun AidenPairingSteps() {
    val palette = AidenTheme.palette
    val steps = listOf(
        stringResource(R.string.pairing_step_open),
        stringResource(R.string.pairing_step_settings),
        stringResource(R.string.pairing_step_scan)
    )
    AidenSettingsGroup(
        title = stringResource(R.string.pairing_steps_title),
        footer = stringResource(R.string.pairing_server_hint)
    ) {
        steps.forEachIndexed { index, step ->
            row {
                AidenSettingsListItem(
                    headline = step,
                    modifier = Modifier,
                    supporting = null,
                    leading = {
                        Box(
                            contentAlignment = Alignment.Center,
                            modifier = Modifier
                                .size(24.dp)
                                .clip(CircleShape)
                                .background(palette.accent.copy(alpha = 0.14f))
                        ) {
                            Text(
                                "${index + 1}",
                                style = MaterialTheme.typography.labelLarge,
                                color = palette.foreground
                            )
                        }
                    },
                    trailing = null
                )
            }
        }
    }
}

/**
 * Single-page progressive pairing layout matching iOS `AidenPairingView`: camera viewfinder
 * first (with in-place `failedQRPayload` de-duplication instead of tearing down CameraX),
 * Nearby on Wi-Fi discovered immediately on screen open, and manual address/code fields folded
 * behind one "Enter address and code" button until asked for or needed.
 */
@Composable
private fun AidenPairingMethods(
    isPairing: Boolean,
    errorMessage: String?,
    onClearError: () -> Unit,
    onScanned: (String, () -> Unit) -> Unit,
    onManualCode: (String, String) -> Unit
) {
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    val reduceMotion = aidenReduceMotion()
    var manualCode by rememberSaveable { mutableStateOf("") }
    var endpointUrl by rememberSaveable { mutableStateOf("") }
    var qrJsonInput by rememberSaveable { mutableStateOf("") }
    var openedManualEntry by rememberSaveable { mutableStateOf(false) }
    var showPastePayload by rememberSaveable { mutableStateOf(false) }
    var selectedNearbyEndpoint by rememberSaveable { mutableStateOf<String?>(null) }
    var cameraState by remember { mutableStateOf(AidenPairingCamera.STARTING) }
    var scanComplete by remember { mutableStateOf(false) }
    var failedQRPayload by remember { mutableStateOf<String?>(null) }
    var discoveryRefresh by remember { mutableIntStateOf(0) }
    val (nearbyDesktops, discoveryError) = rememberNearbyDesktops(enabled = true, refresh = discoveryRefresh)
    val addressFocusRequester = remember { FocusRequester() }
    val codeFocusRequester = remember { FocusRequester() }
    val focusManager = LocalFocusManager.current
    var pendingFocusField by remember { mutableStateOf<String?>(null) }

    val layout = AidenAddComputerLayout.resolve(
        camera = cameraState,
        isPairing = isPairing,
        openedManualEntry = openedManualEntry,
        pickedNearby = selectedNearbyEndpoint != null,
        hasTypedEntry = endpointUrl.isNotEmpty() || manualCode.isNotEmpty() || qrJsonInput.isNotEmpty(),
        hasEntryError = false,
        pairingFailed = errorMessage != null
    )

    LaunchedEffect(layout.showsManualEntry, pendingFocusField) {
        if (!layout.showsManualEntry || pendingFocusField == null) return@LaunchedEffect
        val target = pendingFocusField
        pendingFocusField = null
        runCatching {
            if (target == "code") codeFocusRequester.requestFocus()
            else addressFocusRequester.requestFocus()
        }
    }

    val canConnect = manualCode.replace("-", "").length == 20 && endpointUrl.isNotBlank()
    fun submitManual() {
        if (!isPairing && canConnect) {
            focusManager.clearFocus()
            onManualCode(manualCode, endpointUrl.trim())
        }
    }

    Column(verticalArrangement = Arrangement.spacedBy(16.dp)) {
        Column(
            modifier = Modifier.fillMaxWidth(),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(12.dp)
        ) {
            AidenQRCodeScanner(
                onCodeScanned = { scanned ->
                    if (!scanComplete && scanned != failedQRPayload) {
                        scanComplete = true
                        onClearError()
                        onScanned(scanned) {
                            failedQRPayload = scanned
                            scanComplete = false
                        }
                    }
                },
                ignoredPayload = failedQRPayload,
                didRecognize = scanComplete,
                isScanning = layout.viewfinderScans,
                onCameraStateChanged = { state -> cameraState = state }
            )
            Text(
                text = stringResource(if (isPairing) R.string.pairing_in_progress else layout.caption.textRes),
                style = MaterialTheme.typography.bodyMedium,
                color = palette.secondary,
                textAlign = TextAlign.Center,
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 8.dp)
                    .semantics { if (isPairing) liveRegion = LiveRegionMode.Polite }
            )
        }

        if (nearbyDesktops.isNotEmpty() || discoveryError != null) {
            AidenNearbyDesktopsCard(
                desktops = nearbyDesktops,
                selectedEndpoint = endpointUrl,
                discoveryError = discoveryError,
                enabled = !isPairing,
                onUse = { endpoint ->
                    haptics.selection()
                    endpointUrl = endpoint
                    selectedNearbyEndpoint = endpoint
                    openedManualEntry = true
                    showPastePayload = false
                    onClearError()
                    pendingFocusField = "code"
                },
                onSearchAgain = {
                    haptics.selection()
                    discoveryRefresh++
                }
            )
        }

        errorMessage?.let { AidenPairingError(it) }

        if (!layout.showsManualEntry) {
            TextButton(
                contentPadding = AidenButtonDefaults.TextContentPadding,
                onClick = {
                    haptics.selection()
                    openedManualEntry = true
                    pendingFocusField = "address"
                },
                shape = AidenShape.Button,
                modifier = Modifier
                    .fillMaxWidth()
                    .heightIn(min = AidenUi.MinimumTouchTarget)
            ) {
                Text(
                    text = stringResource(R.string.pairing_enter_address_and_code),
                    style = MaterialTheme.typography.bodyLarge,
                    fontWeight = FontWeight.Medium,
                    color = palette.foreground
                )
            }
        }

        AnimatedVisibility(
            visible = layout.showsManualEntry,
            enter = fadeIn(AidenMotion.nonSpatial(reduceMotion)) + expandVertically(AidenMotion.spatial(reduceMotion)),
            exit = fadeOut(AidenMotion.nonSpatial(reduceMotion)) + shrinkVertically(AidenMotion.spatial(reduceMotion))
        ) {
            Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                if (showPastePayload) {
                    AidenPairingTextField(
                        label = stringResource(R.string.pairing_paste_label),
                        value = qrJsonInput,
                        onValueChange = {
                            qrJsonInput = it
                            onClearError()
                        },
                        placeholder = stringResource(R.string.pairing_paste_placeholder),
                        enabled = !isPairing,
                        singleLine = false,
                        minLines = 4
                    )
                    AidenPairingActionButton(
                        text = stringResource(R.string.pairing_import),
                        busy = isPairing,
                        enabled = qrJsonInput.isNotBlank(),
                        onClick = {
                            focusManager.clearFocus()
                            onScanned(qrJsonInput) {}
                        }
                    )
                } else {
                    AidenPairingTextField(
                        label = stringResource(R.string.pairing_desktop_address),
                        value = endpointUrl,
                        onValueChange = { value ->
                            endpointUrl = value
                            if (selectedNearbyEndpoint != value) selectedNearbyEndpoint = null
                            onClearError()
                        },
                        placeholder = stringResource(R.string.pairing_desktop_address_placeholder),
                        helperText = stringResource(R.string.pairing_desktop_address_helper),
                        enabled = !isPairing,
                        keyboardOptions = KeyboardOptions(
                            keyboardType = KeyboardType.Uri,
                            autoCorrectEnabled = false,
                            imeAction = ImeAction.Next
                        ),
                        keyboardActions = KeyboardActions(onNext = { codeFocusRequester.requestFocus() }),
                        modifier = Modifier.focusRequester(addressFocusRequester)
                    )
                    AidenPairingTextField(
                        label = stringResource(R.string.pairing_setup_code),
                        value = manualCode,
                        onValueChange = { value ->
                            manualCode = formatCrockfordCode(value)
                            onClearError()
                        },
                        placeholder = stringResource(R.string.pairing_setup_code_placeholder),
                        helperText = stringResource(R.string.pairing_setup_code_helper),
                        enabled = !isPairing,
                        textStyle = MaterialTheme.typography.bodyLarge.copy(
                            fontFamily = FontFamily.Monospace,
                            letterSpacing = 2.sp
                        ),
                        keyboardOptions = KeyboardOptions(
                            capitalization = KeyboardCapitalization.Characters,
                            autoCorrectEnabled = false,
                            keyboardType = KeyboardType.Ascii,
                            imeAction = ImeAction.Done
                        ),
                        keyboardActions = KeyboardActions(onDone = { submitManual() }),
                        modifier = Modifier.focusRequester(codeFocusRequester)
                    )
                    AidenPairingActionButton(
                        text = stringResource(R.string.pairing_connect),
                        busy = isPairing,
                        enabled = canConnect,
                        onClick = { submitManual() }
                    )
                }
                TextButton(
                    contentPadding = AidenButtonDefaults.TextContentPadding,
                    onClick = {
                        haptics.selection()
                        showPastePayload = !showPastePayload
                    },
                    shape = AidenShape.Button,
                    modifier = Modifier.heightIn(min = AidenUi.MinimumTouchTarget)
                ) {
                    Text(
                        stringResource(
                            if (showPastePayload) R.string.pairing_back_to_scanning
                            else R.string.pairing_paste_details
                        )
                    )
                }
            }
        }
    }
}

@Composable
private fun AidenNearbyDesktopsCard(
    desktops: List<NearbyDesktop>,
    selectedEndpoint: String,
    discoveryError: String?,
    enabled: Boolean,
    onUse: (String) -> Unit,
    onSearchAgain: () -> Unit
) {
    val palette = AidenTheme.palette
    Surface(
        shape = MaterialTheme.shapes.large,
        color = palette.raised,
        border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant),
        modifier = Modifier.fillMaxWidth()
    ) {
        Column {
            Column(
                modifier = Modifier.padding(start = 16.dp, end = 16.dp, top = 14.dp, bottom = 10.dp),
                verticalArrangement = Arrangement.spacedBy(4.dp)
            ) {
                Text(
                    text = stringResource(R.string.pairing_nearby_title),
                    style = MaterialTheme.typography.titleSmall,
                    fontWeight = FontWeight.SemiBold,
                    color = palette.foreground
                )
                Text(
                    text = discoveryError ?: stringResource(
                        if (desktops.isEmpty()) R.string.pairing_nearby_searching else R.string.pairing_nearby_choose
                    ),
                    style = MaterialTheme.typography.bodySmall,
                    color = if (discoveryError != null) palette.dangerText else palette.secondary,
                    modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite }
                )
            }
            HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
            desktops.forEach { desktop ->
                AidenNearbyComputerRow(
                    name = desktop.name,
                    endpoint = desktop.endpoint,
                    selected = selectedEndpoint == desktop.endpoint,
                    enabled = enabled,
                    onClick = { onUse(desktop.endpoint) }
                )
                HorizontalDivider(
                    color = MaterialTheme.colorScheme.outlineVariant,
                    modifier = Modifier.padding(start = 68.dp)
                )
            }
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .heightIn(min = AidenUi.MinimumTouchTarget)
                    .clickable(enabled = enabled, role = Role.Button, onClick = onSearchAgain)
                    .padding(horizontal = 16.dp, vertical = 12.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(10.dp)
            ) {
                Icon(
                    imageVector = Icons.Outlined.Refresh,
                    contentDescription = null,
                    tint = palette.accent,
                    modifier = Modifier.size(20.dp)
                )
                Text(
                    text = stringResource(R.string.pairing_search_again),
                    style = MaterialTheme.typography.labelLarge,
                    color = palette.accent
                )
            }
        }
    }
}

@Composable
private fun AidenPairingError(message: String) {
    val palette = AidenTheme.palette
    Surface(
        color = MaterialTheme.colorScheme.errorContainer,
        contentColor = MaterialTheme.colorScheme.onErrorContainer,
        shape = MaterialTheme.shapes.medium,
        modifier = Modifier
            .fillMaxWidth()
            .semantics { liveRegion = LiveRegionMode.Polite }
    ) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(12.dp),
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier.padding(16.dp)
        ) {
            Icon(Icons.Outlined.ErrorOutline, contentDescription = null, tint = palette.dangerText)
            Text(message, style = MaterialTheme.typography.bodyMedium)
        }
    }
}

/** Normalizes a typed setup code to Crockford base32 in dash-separated groups of four. */
internal fun formatCrockfordCode(input: String): String =
    input.uppercase()
        .replace("-", "")
        .filter { it in "0123456789ABCDEFGHJKMNPQRSTVWXYZIL" }
        .take(20)
        .chunked(4)
        .joinToString("-")

internal val AidenPairingTabTitles = listOf(R.string.pairing_tab_scan, R.string.pairing_tab_code)

/** Tab the sliding indicator rests under, or null when the advanced paste flow is open. */
internal fun aidenPairingIndicatorTab(selectedTab: Int): Int? =
    selectedTab.takeIf { it in AidenPairingTabTitles.indices }

/**
 * Segmented pairing-mode tabs. A single accent indicator springs between tabs (snapping
 * when motion is reduced) and fades out while the advanced paste flow is open.
 */
@Composable
internal fun AidenPairingModeTabs(
    selectedTab: Int,
    onSelectTab: (Int) -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    val density = LocalDensity.current
    var trackWidthPx by remember { mutableIntStateOf(0) }
    val indicatorTab = aidenPairingIndicatorTab(selectedTab)
    val tabWidth = with(density) { (trackWidthPx / AidenPairingTabTitles.size).toDp() }
    val indicatorOffset by animateDpAsState(
        targetValue = tabWidth * (indicatorTab ?: 0),
        animationSpec = AidenMotion.spatial(reduceMotion),
        label = "pairing_tab_indicator"
    )
    val indicatorAlpha by animateFloatAsState(
        targetValue = if (indicatorTab != null) 1f else 0f,
        animationSpec = AidenMotion.nonSpatial(reduceMotion),
        label = "pairing_tab_indicator_alpha"
    )
    val tabShape = MaterialTheme.shapes.large
    Surface(
        color = MaterialTheme.colorScheme.surfaceContainerHigh,
        shape = MaterialTheme.shapes.extraLarge,
        modifier = modifier.fillMaxWidth()
    ) {
        Box(
            modifier = Modifier
                .padding(4.dp)
                .onSizeChanged { trackWidthPx = it.width }
        ) {
            Box(Modifier.matchParentSize()) {
                Box(
                    modifier = Modifier
                        .offset { IntOffset(indicatorOffset.roundToPx(), 0) }
                        .width(tabWidth)
                        .fillMaxHeight()
                        .graphicsLayer { alpha = indicatorAlpha }
                        .clip(tabShape)
                        .background(palette.accentFill.fill)
                )
            }
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .selectableGroup()
            ) {
                AidenPairingTabTitles.forEachIndexed { index, titleRes ->
                    val selected = selectedTab == index
                    val ink by animateColorAsState(
                        targetValue = if (selected) palette.accentFill.content else palette.secondary,
                        animationSpec = AidenMotion.nonSpatial(reduceMotion),
                        label = "pairing_tab_ink"
                    )
                    val interaction = remember { MutableInteractionSource() }
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .weight(1f)
                            .tactilePress(interaction)
                            .clip(tabShape)
                            .selectable(
                                selected = selected,
                                role = Role.Tab,
                                interactionSource = interaction,
                                indication = ripple(),
                                onClick = { onSelectTab(index) }
                            )
                            .heightIn(min = AidenUi.MinimumTouchTarget)
                            .padding(vertical = 8.dp)
                    ) {
                        Text(
                            text = stringResource(titleRes),
                            style = MaterialTheme.typography.labelLarge,
                            fontWeight = FontWeight.SemiBold,
                            color = ink
                        )
                    }
                }
            }
        }
    }
}

/** Resolved colors for the pairing primary action, shared with unit tests. */
internal data class AidenPairingActionColors(val container: Color, val content: Color)

/**
 * Enabled actions use the same solid accent fill as other filled buttons. Disabled and busy
 * actions use a visible muted container instead of Material's low-contrast default.
 */
internal fun aidenPairingActionColors(palette: AidenPalette, active: Boolean): AidenPairingActionColors =
    if (active) {
        AidenPairingActionColors(container = palette.accentFill.fill, content = palette.accentFill.content)
    } else {
        AidenPairingActionColors(
            container = palette.foreground.copy(alpha = 0.14f),
            content = palette.secondary
        )
    }

/**
 * Full-width squircle pairing action whose press compression shares the button's tap.
 * While [busy] it disables and reads [busyText] instead of spinning.
 */
@Composable
internal fun AidenPairingActionButton(
    text: String,
    busy: Boolean,
    enabled: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    busyText: String = stringResource(R.string.pairing_in_progress_short)
) {
    val palette = AidenTheme.palette
    val interaction = remember { MutableInteractionSource() }
    val active = enabled && !busy
    val appearance = aidenPairingActionColors(palette, active)
    Button(
        onClick = onClick,
        enabled = active,
        interactionSource = interaction,
        colors = ButtonDefaults.buttonColors(
            containerColor = appearance.container,
            contentColor = appearance.content,
            disabledContainerColor = appearance.container,
            disabledContentColor = appearance.content
        ),
        shape = AidenShape.Button,
        modifier = modifier
            .fillMaxWidth()
            .heightIn(min = 52.dp)
            .tactilePress(interaction)
    ) {
        Text(if (busy) busyText else text, fontWeight = FontWeight.SemiBold)
    }
}
