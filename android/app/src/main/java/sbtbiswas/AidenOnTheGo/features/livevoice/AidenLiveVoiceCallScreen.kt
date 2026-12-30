package sbtbiswas.AidenOnTheGo.features.livevoice

import android.Manifest
import android.app.Activity
import android.content.Context
import android.content.ContextWrapper
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.net.Uri
import android.provider.Settings
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsFocusedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material.icons.filled.Mic
import androidx.compose.material.icons.filled.MicOff
import androidx.compose.material.icons.outlined.GraphicEq
import androidx.compose.material.icons.outlined.Info
import androidx.compose.material.icons.outlined.PhotoCamera
import androidx.compose.material.icons.outlined.Settings
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.ripple
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.paneTitle
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import androidx.core.graphics.scale
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleEventEffect
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.config.AidenAppearanceMode
import sbtbiswas.AidenOnTheGo.config.AidenPalette
import sbtbiswas.AidenOnTheGo.features.chat.AidenAttachmentCameraSheet
import sbtbiswas.AidenOnTheGo.features.chat.AidenAudioLevelMeter
import sbtbiswas.AidenOnTheGo.ui.theme.AidenAnimatedPopover
import sbtbiswas.AidenOnTheGo.ui.theme.AidenShape
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.LocalAidenHaptics
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReadableWidth
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import sbtbiswas.AidenOnTheGo.ui.theme.tactilePress
import java.io.ByteArrayOutputStream
import kotlin.math.max

/** Test tags for the Live Voice call screen and its controls. */
object AidenLiveVoiceCallTags {
    const val SCREEN = "live_voice_call"
    const val CLOSE = "live_voice_close"
    const val MACHINE_PILL = "live_voice_machine"
    const val TITLE = "live_voice_title"
    const val SUBTITLE = "live_voice_subtitle"
    const val DURATION = "live_voice_duration"
    const val DEMO = "live_voice_demo"
    const val CAPTIONS_TOGGLE = "live_voice_captions_toggle"
    const val ORB = "live_voice_orb"
    const val STATUS = "live_voice_status"
    const val LEVEL_METER = "live_voice_level_meter"
    const val INTERRUPT_HINT = "live_voice_interrupt_hint"
    const val CAPTIONS = "live_voice_captions"
    const val CAPTION_ROW_PREFIX = "live_voice_caption_"
    const val PERMISSION = "live_voice_permission"
    const val PERMISSION_ACTION = "live_voice_permission_action"
    const val CAMERA = "live_voice_camera"
    const val MUTE = "live_voice_mute"
    const val SPEAKER = "live_voice_speaker"
    const val PTT = "live_voice_ptt"
    const val PTT_TOGGLE = "live_voice_ptt_toggle"
    const val INTERRUPT = "live_voice_interrupt"
    const val END = "live_voice_end"
    const val RETRY = "live_voice_retry"
    const val DONE = "live_voice_done"
    const val TERMINAL_MESSAGE = "live_voice_terminal_message"
    const val START_CARD = "live_voice_start_card"
    const val START_CALL = "live_voice_start_call"
    const val ABOUT = "live_voice_about"
    const val ABOUT_DIALOG = "live_voice_about_dialog"
}

/**
 * Full-screen Live Voice call with 1:1 iOS `AidenLiveVoiceCallView` parity: forced dark appearance
 * keeping the user's preset/contrast/Reduce Motion, a minimal top bar (`[∨]`, frosted
 * `Voice · <Machine>` capsule, `[ⓘ]` popover), Aiden's Bot sprite inside voice-reactive rings,
 * bold `Aiden` + 5-bar level meter status row, a 2-turn scrolling caption card, and the 3-button
 * bottom bar (`Camera`, `Mute/Unmute`, solid danger `✕` End Call).
 */
@Composable
fun AidenLiveVoiceCallScreen(
    state: AidenLiveVoiceScreenState,
    actions: AidenLiveVoiceScreenActions,
    modifier: Modifier = Modifier,
    levelProvider: (() -> Float)? = null
) {
    val currentConfig = AidenTheme.config
    if (currentConfig.mode == AidenAppearanceMode.DARK) {
        AidenLiveVoiceCallScreenContent(
            state = state,
            actions = actions,
            modifier = modifier,
            levelProvider = levelProvider
        )
    } else {
        AidenTheme(config = aidenLiveVoiceDarkAppearanceConfig(currentConfig)) {
            AidenLiveVoiceCallScreenContent(
                state = state,
                actions = actions,
                modifier = modifier,
                levelProvider = levelProvider
            )
        }
    }
}

@Composable
private fun AidenLiveVoiceCallScreenContent(
    state: AidenLiveVoiceScreenState,
    actions: AidenLiveVoiceScreenActions,
    modifier: Modifier = Modifier,
    levelProvider: (() -> Float)? = null
) {
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    val context = LocalContext.current
    val density = LocalDensity.current
    val scope = rememberCoroutineScope()
    var showAbout by rememberSaveable { mutableStateOf(false) }
    var showCamera by rememberSaveable { mutableStateOf(false) }
    val hasCamera = remember(context) {
        context.packageManager.hasSystemFeature(PackageManager.FEATURE_CAMERA_ANY)
    }

    fun micGranted(): Boolean =
        ContextCompat.checkSelfPermission(context, Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED

    fun micRationale(): Boolean = context.findLiveVoiceActivity()?.let {
        ActivityCompat.shouldShowRequestPermissionRationale(it, Manifest.permission.RECORD_AUDIO)
    } ?: false

    var permissionGranted by remember { mutableStateOf(micGranted()) }
    var askedBefore by rememberSaveable { mutableStateOf(false) }
    var showRationale by remember { mutableStateOf(micRationale()) }
    var awaitingPermission by rememberSaveable { mutableStateOf(false) }
    LifecycleEventEffect(Lifecycle.Event.ON_RESUME) {
        permissionGranted = micGranted()
        showRationale = micRationale()
    }
    val permissionLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.RequestPermission()
    ) { result ->
        askedBefore = true
        permissionGranted = result
        showRationale = micRationale()
    }
    val micAllowed = state.isDemoMode || permissionGranted
    val micAccess = aidenLiveVoiceMicrophoneAccess(micAllowed, askedBefore, showRationale)
    val requestMicrophone = {
        awaitingPermission = true
        if (micAccess == AidenLiveVoiceMicrophoneAccess.BLOCKED) {
            context.openLiveVoiceSettings()
        } else {
            permissionLauncher.launch(Manifest.permission.RECORD_AUDIO)
        }
    }
    val currentOnRetry by rememberUpdatedState(actions.onRetry)
    LaunchedEffect(permissionGranted, state.isDemoMode, awaitingPermission) {
        if (awaitingPermission && micAllowed) {
            awaitingPermission = false
            currentOnRetry()
        }
    }

    val showsStartCard = aidenLiveVoiceShowsStartCard(
        phase = state.phase,
        isDemoMode = state.isDemoMode,
        isReadyToStart = state.isReadyToStart,
        micAllowed = micAllowed
    ) && actions.onStartCall != null
    val statusText = if (!micAllowed && !state.phase.isTerminal) {
        stringResource(R.string.live_voice_status_permission)
    } else {
        stringResource(
            aidenLiveVoiceStatusLabelRes(
                phase = state.phase,
                isMuted = state.isMuted,
                isReadyToStart = showsStartCard,
                isPausedBySystem = state.isPausedBySystem
            )
        )
    }
    val statusColor = when {
        state.phase == AidenLiveVoiceUiPhase.ERROR -> palette.dangerText
        state.isPausedBySystem || state.isMuted || state.phase == AidenLiveVoiceUiPhase.ENDED -> palette.secondary
        else -> palette.foreground
    }
    val visibleCaptions = remember(state.captions) { aidenLiveVoiceVisibleCaptions(state.captions) }
    val isTerminal = state.phase.isTerminal
    val resolvedLevelProvider: () -> Float = levelProvider ?: {
        when {
            state.isMuted || state.isPausedBySystem -> 0f
            state.phase == AidenLiveVoiceUiPhase.SPEAKING -> state.speakerLevel
            else -> state.micLevel
        }
    }
    val showsAudioMeter = state.phase.isConnected && !state.isMuted && !state.isPausedBySystem && micAllowed
    val endedMessage = if (isTerminal) {
        val detailRes = aidenLiveVoiceTerminalDetailRes(
            phase = state.phase,
            statusDetailRes = state.statusDetailRes
                ?: aidenLiveVoiceStatusDetailResForMessage(state.errorMessage),
            errorMessage = state.errorMessage
        )
        if (detailRes != null) {
            stringResource(detailRes)
        } else {
            state.errorMessage?.trim().orEmpty()
        }.takeIf { it.isNotEmpty() }
    } else {
        null
    }

    Box(
        modifier = modifier
            .fillMaxSize()
            .background(palette.canvas)
            .statusBarsPadding()
            .navigationBarsPadding()
            .imePadding()
            .testTag(AidenLiveVoiceCallTags.SCREEN)
    ) {
        Column(
            modifier = Modifier
                .fillMaxSize()
                .aidenReadableWidth()
                .padding(horizontal = 16.dp)
                .padding(top = 8.dp, bottom = 16.dp),
            horizontalAlignment = Alignment.CenterHorizontally
        ) {
            AidenLiveVoiceTopBar(
                machineName = state.machineName,
                isConnected = state.phase.isConnected,
                onClose = {
                    haptics.selection()
                    actions.onEndCall()
                    actions.onDismiss()
                },
                onShowAbout = {
                    haptics.selection()
                    showAbout = true
                }
            )

            BoxWithConstraints(
                modifier = Modifier
                    .fillMaxWidth()
                    .weight(1f),
                contentAlignment = Alignment.Center
            ) {
                val maxAvatarCap = if (density.fontScale >= 1.5f) 150.dp else 280.dp
                val ringsSize = minOf(
                    maxAvatarCap,
                    maxWidth * 0.78f,
                    maxHeight * if (!micAllowed && !isTerminal) 0.30f else 0.38f
                ).coerceAtLeast(120.dp)
                val captionsMaxHeight = (maxHeight * if (density.fontScale >= 1.5f) 0.34f else 0.28f)
                    .coerceAtLeast(120.dp)

                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .verticalScroll(rememberScrollState())
                        .heightIn(min = maxHeight),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.SpaceBetween
                ) {
                    Spacer(Modifier.height(8.dp))

                    Column(
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.spacedBy(16.dp)
                    ) {
                        AidenLiveVoiceAvatarRings(
                            levelProvider = resolvedLevelProvider,
                            avatarState = aidenLiveVoiceAvatarState(state.phase),
                            size = ringsSize,
                            isActive = state.phase.isLive && !state.isMuted && !state.isPausedBySystem,
                            modifier = Modifier.testTag(AidenLiveVoiceCallTags.ORB)
                        )
                        Column(
                            horizontalAlignment = Alignment.CenterHorizontally,
                            verticalArrangement = Arrangement.spacedBy(4.dp)
                        ) {
                            Text(
                                text = stringResource(R.string.live_voice_title),
                                style = MaterialTheme.typography.titleLarge.copy(
                                    fontSize = 22.sp,
                                    fontWeight = FontWeight.Bold
                                ),
                                color = palette.foreground,
                                textAlign = TextAlign.Center,
                                modifier = Modifier
                                    .testTag(AidenLiveVoiceCallTags.TITLE)
                                    .semantics { heading() }
                            )
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                                modifier = Modifier
                                    .testTag(AidenLiveVoiceCallTags.STATUS)
                                    .semantics(mergeDescendants = true) {
                                        liveRegion = LiveRegionMode.Polite
                                    }
                            ) {
                                if (showsAudioMeter) {
                                    AidenLiveVoiceLevelMeter(
                                        levelProvider = resolvedLevelProvider,
                                        tint = palette.foreground,
                                        modifier = Modifier.testTag(AidenLiveVoiceCallTags.LEVEL_METER)
                                    )
                                }
                                Text(
                                    text = statusText,
                                    style = MaterialTheme.typography.bodyMedium,
                                    fontWeight = FontWeight.Medium,
                                    color = statusColor,
                                    textAlign = TextAlign.Center
                                )
                            }
                        }
                    }

                    Spacer(Modifier.height(12.dp))

                    when {
                        showsStartCard -> {
                            AidenLiveVoiceStartCard(
                                onStart = { actions.onStartCall.invoke() },
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .padding(bottom = 12.dp)
                            )
                        }
                        !micAllowed && !isTerminal -> {
                            AidenLiveVoicePermissionCard(
                                blocked = micAccess == AidenLiveVoiceMicrophoneAccess.BLOCKED,
                                onAction = requestMicrophone,
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .padding(bottom = 12.dp)
                            )
                        }
                        visibleCaptions.isNotEmpty() -> {
                            AidenLiveVoiceCaptionsPanel(
                                captions = visibleCaptions,
                                maxHeight = captionsMaxHeight,
                                modifier = Modifier
                                    .padding(bottom = 12.dp)
                                    .testTag(AidenLiveVoiceCallTags.CAPTIONS)
                            )
                        }
                        else -> {
                            Spacer(Modifier.height(8.dp))
                        }
                    }
                }
            }

            if (isTerminal) {
                AidenLiveVoiceTerminalActions(
                    endedMessage = endedMessage,
                    canRetry = state.canRetry,
                    onRetry = {
                        if (!micAllowed) requestMicrophone() else actions.onRetry()
                    },
                    onDone = actions.onDismiss
                )
            } else if (!showsStartCard) {
                AidenLiveVoiceControlDock(
                    state = state,
                    micAllowed = micAllowed,
                    hasCamera = hasCamera,
                    onOpenCamera = {
                        haptics.selection()
                        showCamera = true
                    },
                    onToggleMute = {
                        haptics.selection()
                        actions.onToggleMute()
                    },
                    onEndCall = {
                        haptics.warning()
                        actions.onEndCall()
                    }
                )
            }
        }

        if (showAbout) {
            AidenLiveVoiceAboutPopover(onDismiss = { showAbout = false })
        }

        if (showCamera) {
            AidenAttachmentCameraSheet(
                onBack = { showCamera = false },
                onCaptured = { photo ->
                    showCamera = false
                    scope.launch {
                        val compressed = withContext(Dispatchers.IO) {
                            compressLiveVoiceCameraFrame(photo.bytes)
                        }
                        if (compressed != null) {
                            actions.onSendFrame(compressed)
                        }
                    }
                }
            )
        }
    }
}

@Composable
private fun AidenLiveVoiceLevelMeter(
    levelProvider: () -> Float,
    tint: Color,
    modifier: Modifier = Modifier
) {
    val currentLevelProvider by rememberUpdatedState(levelProvider)
    var levels by remember { mutableStateOf(List(5) { 0f }) }
    LaunchedEffect(Unit) {
        while (true) {
            val sample = currentLevelProvider().let { if (it.isFinite()) it.coerceIn(0f, 1f) else 0f }
            levels = (levels.drop(1) + sample)
            delay(60L)
        }
    }
    AidenAudioLevelMeter(
        levels = levels,
        barCount = 5,
        barWidth = 3.dp,
        maxHeight = 14.dp,
        tint = tint,
        modifier = modifier
    )
}

@Composable
private fun AidenLiveVoiceTopBar(
    machineName: String,
    isConnected: Boolean,
    onClose: () -> Unit,
    onShowAbout: () -> Unit
) {
    val palette = AidenTheme.palette
    val closeLabel = stringResource(R.string.live_voice_close_cd)
    val aboutLabel = stringResource(R.string.live_voice_about_title)
    val cleanMachine = machineName.trim()
    val pillLabel = if (cleanMachine.isNotEmpty()) {
        stringResource(R.string.live_voice_subtitle_format, cleanMachine)
    } else {
        stringResource(R.string.live_voice_pill_fallback)
    }
    val pillDescription = if (cleanMachine.isNotEmpty()) {
        stringResource(R.string.live_voice_machine_cd, cleanMachine)
    } else {
        pillLabel
    }

    Row(
        modifier = Modifier.fillMaxWidth(),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp)
    ) {
        AidenLiveVoiceRoundButton(
            icon = Icons.Default.KeyboardArrowDown,
            contentDescription = closeLabel,
            onClick = onClose,
            modifier = Modifier.testTag(AidenLiveVoiceCallTags.CLOSE),
            coverSize = 48.dp,
            visualSize = 44.dp,
            iconSize = 22.dp
        )
        Box(
            modifier = Modifier.weight(1f),
            contentAlignment = Alignment.Center
        ) {
            Surface(
                shape = CircleShape,
                color = palette.raised.copy(alpha = 0.85f),
                border = BorderStroke(1.dp, palette.foreground.copy(alpha = 0.10f)),
                modifier = Modifier
                    .heightIn(min = 44.dp)
                    .testTag(AidenLiveVoiceCallTags.MACHINE_PILL)
                    .semantics(mergeDescendants = true) {
                        contentDescription = pillDescription
                    }
            ) {
                Row(
                    modifier = Modifier.padding(horizontal = 16.dp, vertical = 10.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp)
                ) {
                    Box(
                        modifier = Modifier
                            .size(8.dp)
                            .clip(CircleShape)
                            .background(if (isConnected) palette.success else palette.secondary)
                            .clearAndSetSemantics {}
                    )
                    Text(
                        text = pillLabel,
                        style = MaterialTheme.typography.labelLarge,
                        fontWeight = FontWeight.SemiBold,
                        color = palette.foreground,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis
                    )
                }
            }
        }
        AidenLiveVoiceRoundButton(
            icon = Icons.Outlined.Info,
            contentDescription = aboutLabel,
            onClick = onShowAbout,
            modifier = Modifier.testTag(AidenLiveVoiceCallTags.ABOUT),
            coverSize = 48.dp,
            visualSize = 44.dp,
            iconSize = 20.dp
        )
    }
}

@Composable
private fun AidenLiveVoiceControlDock(
    state: AidenLiveVoiceScreenState,
    micAllowed: Boolean,
    hasCamera: Boolean,
    onOpenCamera: () -> Unit,
    onToggleMute: () -> Unit,
    onEndCall: () -> Unit
) {
    val cameraLabel = stringResource(R.string.live_voice_camera_cd)
    val mutedLabel = stringResource(if (state.isMuted) R.string.live_voice_unmute_cd else R.string.live_voice_mute_cd)
    val endLabel = stringResource(R.string.live_voice_end_call_cd)
    val connected = state.phase.isConnected

    Row(
        modifier = Modifier
            .fillMaxWidth()
            .padding(top = 8.dp),
        horizontalArrangement = Arrangement.spacedBy(24.dp, Alignment.CenterHorizontally),
        verticalAlignment = Alignment.CenterVertically
    ) {
        if (state.offersCamera) {
            AidenLiveVoiceRoundButton(
                icon = Icons.Outlined.PhotoCamera,
                contentDescription = cameraLabel,
                onClick = onOpenCamera,
                modifier = Modifier.testTag(AidenLiveVoiceCallTags.CAMERA),
                isOn = false,
                enabled = connected && hasCamera && micAllowed,
                coverSize = 70.dp,
                visualSize = 64.dp,
                iconSize = 24.dp
            )
        }
        AidenLiveVoiceRoundButton(
            icon = if (state.isMuted) Icons.Default.MicOff else Icons.Default.Mic,
            contentDescription = mutedLabel,
            onClick = onToggleMute,
            modifier = Modifier.testTag(AidenLiveVoiceCallTags.MUTE),
            isOn = state.isMuted,
            enabled = connected && micAllowed,
            coverSize = 70.dp,
            visualSize = 64.dp,
            iconSize = 24.dp
        )
        AidenLiveVoiceRoundButton(
            icon = Icons.Default.Close,
            contentDescription = endLabel,
            onClick = onEndCall,
            modifier = Modifier.testTag(AidenLiveVoiceCallTags.END),
            destructive = true,
            enabled = state.phase.isLive,
            coverSize = 70.dp,
            visualSize = 64.dp,
            iconSize = 26.dp
        )
    }
}

@Composable
private fun AidenLiveVoiceTerminalActions(
    endedMessage: String?,
    canRetry: Boolean,
    onRetry: () -> Unit,
    onDone: () -> Unit
) {
    val palette = AidenTheme.palette
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .padding(top = 8.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(12.dp)
    ) {
        if (endedMessage != null) {
            Text(
                text = endedMessage,
                style = MaterialTheme.typography.bodyMedium,
                color = palette.secondary,
                textAlign = TextAlign.Center,
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 8.dp)
                    .testTag(AidenLiveVoiceCallTags.TERMINAL_MESSAGE)
                    .semantics { liveRegion = LiveRegionMode.Polite }
            )
        }
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(12.dp),
            verticalAlignment = Alignment.CenterVertically
        ) {
            AidenLiveVoiceActionPill(
                text = stringResource(R.string.live_voice_done),
                onClick = onDone,
                modifier = Modifier
                    .weight(1f)
                    .testTag(AidenLiveVoiceCallTags.DONE),
                kind = AidenLiveVoiceActionKind.SOFT
            )
            if (canRetry) {
                AidenLiveVoiceActionPill(
                    text = stringResource(R.string.live_voice_retry),
                    onClick = onRetry,
                    modifier = Modifier
                        .weight(1f)
                        .testTag(AidenLiveVoiceCallTags.RETRY),
                    kind = AidenLiveVoiceActionKind.PRIMARY
                )
            }
        }
    }
}

@Composable
private fun AidenLiveVoiceRoundButton(
    icon: ImageVector,
    contentDescription: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    isOn: Boolean = false,
    enabled: Boolean = true,
    destructive: Boolean = false,
    coverSize: Dp = 70.dp,
    visualSize: Dp = 64.dp,
    iconSize: Dp = 24.dp
) {
    val palette = AidenTheme.palette
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    val shape = CircleShape
    val fill = when {
        destructive -> palette.dangerFill.fill
        isOn -> palette.foreground
        else -> palette.foreground.copy(alpha = 0.10f)
    }
    val contentColor = when {
        destructive -> palette.dangerFill.content
        isOn -> palette.canvas
        else -> palette.foreground
    }

    Box(
        modifier = modifier
            .size(coverSize)
            .then(if (focused) Modifier.border(2.dp, palette.focusRing, shape) else Modifier),
        contentAlignment = Alignment.Center
    ) {
        Box(
            modifier = Modifier
                .size(visualSize)
                .alpha(if (enabled) 1f else 0.4f)
                .clip(shape)
                .background(fill)
                .tactilePress(interaction, targetScale = 0.94f)
                .clickable(
                    enabled = enabled,
                    role = Role.Button,
                    interactionSource = interaction,
                    indication = ripple(),
                    onClick = onClick
                )
                .semantics {
                    role = Role.Button
                    this.contentDescription = contentDescription
                    if (isOn) selected = true
                },
            contentAlignment = Alignment.Center
        ) {
            Icon(
                imageVector = icon,
                contentDescription = null,
                tint = contentColor,
                modifier = Modifier.size(iconSize)
            )
        }
    }
}

private enum class AidenLiveVoiceActionKind { PRIMARY, SOFT }

@Composable
private fun AidenLiveVoiceActionPill(
    text: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    kind: AidenLiveVoiceActionKind = AidenLiveVoiceActionKind.PRIMARY,
    icon: ImageVector? = null,
    enabled: Boolean = true
) {
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    val shape = CircleShape
    val fill = when (kind) {
        AidenLiveVoiceActionKind.PRIMARY -> palette.accentFill.fill
        AidenLiveVoiceActionKind.SOFT -> palette.foreground.copy(alpha = 0.10f)
    }
    val contentColor = when (kind) {
        AidenLiveVoiceActionKind.PRIMARY -> palette.accentFill.content
        AidenLiveVoiceActionKind.SOFT -> palette.foreground
    }

    Box(
        modifier = modifier
            .heightIn(min = 58.dp)
            .then(if (focused) Modifier.border(2.dp, palette.focusRing, shape) else Modifier)
            .padding(3.dp),
        contentAlignment = Alignment.Center
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(min = 52.dp)
                .clip(shape)
                .background(if (enabled) fill else fill.copy(alpha = 0.38f))
                .tactilePress(interaction, targetScale = 0.98f)
                .clickable(
                    enabled = enabled,
                    role = Role.Button,
                    interactionSource = interaction,
                    indication = ripple(),
                    onClick = {
                        haptics.selection()
                        onClick()
                    }
                )
                .padding(horizontal = 18.dp, vertical = 12.dp),
            horizontalArrangement = Arrangement.Center,
            verticalAlignment = Alignment.CenterVertically
        ) {
            if (icon != null) {
                Icon(
                    imageVector = icon,
                    contentDescription = null,
                    tint = contentColor,
                    modifier = Modifier.size(18.dp)
                )
                Spacer(Modifier.width(6.dp))
            }
            Text(
                text = text,
                style = MaterialTheme.typography.labelLarge,
                fontWeight = FontWeight.SemiBold,
                color = contentColor,
                maxLines = 1
            )
        }
    }
}

@Composable
private fun AidenLiveVoiceStartCard(
    onStart: () -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    Surface(
        shape = MaterialTheme.shapes.large,
        color = palette.raised,
        modifier = modifier.testTag(AidenLiveVoiceCallTags.START_CARD)
    ) {
        Column(
            modifier = Modifier.padding(18.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(10.dp)
        ) {
            Icon(
                imageVector = Icons.Outlined.GraphicEq,
                contentDescription = null,
                tint = palette.accent,
                modifier = Modifier.size(26.dp)
            )
            Text(
                text = stringResource(R.string.live_voice_idle_ready_body),
                style = MaterialTheme.typography.bodyMedium,
                color = palette.secondary,
                textAlign = TextAlign.Center
            )
            AidenLiveVoiceActionPill(
                text = stringResource(R.string.live_voice_start_call),
                onClick = onStart,
                modifier = Modifier
                    .fillMaxWidth()
                    .testTag(AidenLiveVoiceCallTags.START_CALL),
                icon = Icons.Outlined.GraphicEq
            )
        }
    }
}

@Composable
private fun AidenLiveVoiceAboutPopover(onDismiss: () -> Unit) {
    val palette = AidenTheme.palette
    AidenAnimatedPopover(
        onDismissRequest = onDismiss,
        alignment = Alignment.TopEnd,
        transformOrigin = TransformOrigin(0.92f, 0f)
    ) {
        Surface(
            shape = AidenShape.Dialog,
            color = palette.raised,
            border = BorderStroke(1.dp, palette.foreground.copy(alpha = 0.10f)),
            modifier = Modifier
                .statusBarsPadding()
                .padding(top = 60.dp, start = 16.dp, end = 16.dp)
                .widthIn(max = 300.dp)
                .testTag(AidenLiveVoiceCallTags.ABOUT_DIALOG)
        ) {
            Text(
                text = stringResource(R.string.live_voice_about_body),
                style = MaterialTheme.typography.bodyMedium,
                color = palette.foreground,
                modifier = Modifier.padding(16.dp)
            )
        }
    }
}

@Composable
private fun AidenLiveVoicePermissionCard(
    blocked: Boolean,
    onAction: () -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val title = stringResource(R.string.live_voice_permission_title)
    val body = stringResource(
        if (blocked) R.string.live_voice_permission_blocked else R.string.live_voice_permission_body
    )
    val actionLabel = stringResource(
        if (blocked) R.string.live_voice_permission_open_settings else R.string.live_voice_permission_allow
    )

    Surface(
        shape = MaterialTheme.shapes.large,
        color = palette.raised,
        modifier = modifier.testTag(AidenLiveVoiceCallTags.PERMISSION)
    ) {
        Column(
            modifier = Modifier.padding(18.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(8.dp)
        ) {
            Icon(
                imageVector = Icons.Default.Mic,
                contentDescription = null,
                tint = palette.accent,
                modifier = Modifier.size(26.dp)
            )
            Text(
                text = title,
                style = MaterialTheme.typography.titleMedium,
                fontWeight = FontWeight.SemiBold,
                color = palette.foreground,
                textAlign = TextAlign.Center,
                modifier = Modifier.semantics { heading() }
            )
            Text(
                text = body,
                style = MaterialTheme.typography.bodyMedium,
                color = palette.secondary,
                textAlign = TextAlign.Center
            )
            Spacer(Modifier.height(2.dp))
            AidenLiveVoiceActionPill(
                text = actionLabel,
                onClick = onAction,
                modifier = Modifier
                    .fillMaxWidth()
                    .testTag(AidenLiveVoiceCallTags.PERMISSION_ACTION),
                icon = if (blocked) Icons.Outlined.Settings else Icons.Default.Mic
            )
        }
    }
}

@Composable
private fun AidenLiveVoiceCaptionsPanel(
    captions: List<AidenLiveVoiceUiCaption>,
    maxHeight: Dp,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    val scrollState = rememberScrollState()
    val ellipsis = stringResource(R.string.live_voice_caption_ellipsis)
    val captionsLabel = stringResource(R.string.live_voice_captions_label)
    val lastCaption = captions.lastOrNull()
    LaunchedEffect(lastCaption?.id, lastCaption?.text, captions.size) {
        snapshotFlow { scrollState.maxValue }.collectLatest { max ->
            if (max > 0) {
                if (reduceMotion) scrollState.scrollTo(max) else scrollState.animateScrollTo(max)
            }
        }
    }

    Surface(
        shape = MaterialTheme.shapes.large,
        color = palette.raised,
        modifier = modifier
            .fillMaxWidth()
            .semantics { paneTitle = captionsLabel }
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(max = maxHeight)
                .verticalScroll(scrollState)
                .padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp)
        ) {
            captions.forEach { caption ->
                AidenLiveVoiceCaptionRow(
                    caption = caption,
                    ellipsis = ellipsis,
                    palette = palette,
                    modifier = Modifier.testTag(AidenLiveVoiceCallTags.CAPTION_ROW_PREFIX + caption.id)
                )
            }
        }
    }
}

@Composable
private fun AidenLiveVoiceCaptionRow(
    caption: AidenLiveVoiceUiCaption,
    ellipsis: String,
    palette: AidenPalette,
    modifier: Modifier = Modifier
) {
    val speaker = stringResource(aidenLiveVoiceCaptionSpeakerRes(caption.isUser))
    val displayText = aidenLiveVoiceCaptionText(caption.text, ellipsis)
    val textColor = if (caption.isUser) palette.secondary else palette.foreground
    val textStyle = if (caption.isUser) {
        MaterialTheme.typography.bodyMedium
    } else {
        MaterialTheme.typography.bodyLarge
    }
    val textWeight = if (caption.isUser) FontWeight.Normal else FontWeight.Medium

    Column(
        modifier = modifier
            .fillMaxWidth()
            .semantics(mergeDescendants = true) {}
    ) {
        Text(
            text = speaker,
            style = MaterialTheme.typography.labelSmall,
            fontWeight = FontWeight.SemiBold,
            color = palette.secondary
        )
        Spacer(Modifier.height(2.dp))
        if (caption.isFinal) {
            SelectionContainer {
                Text(
                    text = displayText,
                    style = textStyle,
                    fontWeight = textWeight,
                    color = textColor
                )
            }
        } else {
            Text(
                text = displayText,
                style = textStyle.copy(fontStyle = FontStyle.Italic),
                fontWeight = textWeight,
                color = textColor
            )
        }
    }
}

/**
 * Resizes a captured camera JPEG to at most 1,024px on its long side and compresses it to fit
 * under [AidenLiveVoiceCallController.MAX_FRAME_BYTES], matching iOS `AidenLiveVoiceCameraPicker.jpeg`.
 */
internal fun compressLiveVoiceCameraFrame(
    jpegBytes: ByteArray,
    maxLongSide: Int = 1_024,
    maxBytes: Int = AidenLiveVoiceCallController.MAX_FRAME_BYTES
): ByteArray? {
    if (jpegBytes.isEmpty()) return null
    val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    BitmapFactory.decodeByteArray(jpegBytes, 0, jpegBytes.size, bounds)
    val sourceWidth = bounds.outWidth
    val sourceHeight = bounds.outHeight
    if (sourceWidth <= 0 || sourceHeight <= 0) return null
    val (targetWidth, targetHeight) = aidenLiveVoiceFrameTargetSize(sourceWidth, sourceHeight, maxLongSide)
    if (targetWidth <= 0 || targetHeight <= 0) return null

    val decodeOptions = BitmapFactory.Options().apply {
        var sample = 1
        while (max(sourceWidth, sourceHeight) / (sample * 2) >= maxLongSide) sample *= 2
        inSampleSize = sample
    }
    val decoded = BitmapFactory.decodeByteArray(jpegBytes, 0, jpegBytes.size, decodeOptions) ?: return null
    return try {
        val scaled = if (decoded.width > targetWidth || decoded.height > targetHeight) {
            decoded.scale(targetWidth, targetHeight)
        } else {
            decoded
        }
        try {
            for (quality in intArrayOf(70, 50, 30)) {
                val output = ByteArrayOutputStream()
                if (!scaled.compress(Bitmap.CompressFormat.JPEG, quality, output)) continue
                val encoded = output.toByteArray()
                if (encoded.isNotEmpty() && encoded.size <= maxBytes) return encoded
            }
            null
        } finally {
            if (scaled !== decoded) scaled.recycle()
        }
    } finally {
        decoded.recycle()
    }
}

private fun Context.findLiveVoiceActivity(): Activity? =
    generateSequence(this) { (it as? ContextWrapper)?.baseContext }
        .filterIsInstance<Activity>()
        .firstOrNull()

private fun Context.openLiveVoiceSettings() {
    startActivity(
        Intent(
            Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
            Uri.fromParts("package", packageName, null)
        ).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
    )
}
