package sbtbiswas.AidenOnTheGo.features.livevoice

import android.Manifest
import android.app.Activity
import android.content.Context
import android.content.ContextWrapper
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.provider.Settings
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.focusable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.waitForUpOrCancellation
import androidx.compose.foundation.indication
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.PressInteraction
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
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.CallEnd
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material.icons.filled.Mic
import androidx.compose.material.icons.filled.MicOff
import androidx.compose.material.icons.filled.Stop
import androidx.compose.material.icons.outlined.ErrorOutline
import androidx.compose.material.icons.outlined.GraphicEq
import androidx.compose.material.icons.outlined.Headset
import androidx.compose.material.icons.outlined.Info
import androidx.compose.material.icons.outlined.Settings
import androidx.compose.material.icons.outlined.SpeakerPhone
import androidx.compose.material.icons.outlined.Subtitles
import androidx.compose.material.icons.outlined.SubtitlesOff
import androidx.compose.material.icons.outlined.TouchApp
import androidx.compose.material3.AlertDialog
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
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.disabled
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.paneTitle
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleEventEffect
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.config.AidenPalette
import sbtbiswas.AidenOnTheGo.ui.theme.AidenDialogConfirmButton
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.AidenUi
import sbtbiswas.AidenOnTheGo.ui.theme.AidenShape
import sbtbiswas.AidenOnTheGo.ui.theme.LocalAidenHaptics
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReadableWidth
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import sbtbiswas.AidenOnTheGo.ui.theme.tactilePress
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.launch

/** Test tags for the Live Voice call screen and its controls. */
object AidenLiveVoiceCallTags {
    const val SCREEN = "live_voice_call"
    const val CLOSE = "live_voice_close"
    const val TITLE = "live_voice_title"
    const val SUBTITLE = "live_voice_subtitle"
    const val DURATION = "live_voice_duration"
    const val DEMO = "live_voice_demo"
    const val CAPTIONS_TOGGLE = "live_voice_captions_toggle"
    const val ORB = "live_voice_orb"
    const val STATUS = "live_voice_status"
    const val INTERRUPT_HINT = "live_voice_interrupt_hint"
    const val CAPTIONS = "live_voice_captions"
    const val CAPTION_ROW_PREFIX = "live_voice_caption_"
    const val PERMISSION = "live_voice_permission"
    const val PERMISSION_ACTION = "live_voice_permission_action"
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
 * Full-screen Live Voice call, matching iOS `AidenLiveVoiceCallView`: a top bar with the call
 * target, duration, optional Demo chip and captions toggle; the draw-phase aurora orb and status
 * in the middle; a toggleable auto-scrolling captions card; and the call dock with Mute,
 * Speaker/Earpiece, Push-to-Talk (or Interrupt while Aiden speaks) and the red End Call button.
 *
 * The microphone permission is requested in place when missing (bypassed in demo mode), with
 * an Open Settings fallback once Android will no longer show the system prompt.
 */
@Composable
fun AidenLiveVoiceCallScreen(
    state: AidenLiveVoiceScreenState,
    actions: AidenLiveVoiceScreenActions,
    modifier: Modifier = Modifier,
    levelProvider: (() -> Float)? = null
) {
    val palette = AidenTheme.palette
    val haptics = LocalAidenHaptics.current
    val context = LocalContext.current
    var showCaptions by rememberSaveable { mutableStateOf(true) }
    var showAbout by rememberSaveable { mutableStateOf(false) }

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

    val fallbackTitle = stringResource(R.string.live_voice_title)
    val title = state.targetTitle.trim().ifEmpty { fallbackTitle }
    val subtitle = aidenLiveVoiceSubtitle(
        subtitle = state.subtitle,
        machineName = state.machineName,
        format = stringResource(R.string.live_voice_subtitle_format)
    )
    val duration = remember(state.elapsedSeconds) { aidenFormatLiveVoiceDuration(state.elapsedSeconds) }
    val durationDescription = stringResource(R.string.live_voice_duration_cd, duration)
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
                state.phase,
                state.isMuted,
                isReadyToStart = showsStartCard
            )
        )
    }
    val statusColor = when {
        state.phase == AidenLiveVoiceUiPhase.ERROR -> palette.dangerText
        state.isMuted || state.phase == AidenLiveVoiceUiPhase.ENDED -> palette.secondary
        else -> palette.foreground
    }
    val visibleCaptions = remember(state.captions) { aidenLiveVoiceVisibleCaptions(state.captions) }
    val isTerminal = state.phase.isTerminal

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
                title = title,
                subtitle = subtitle,
                duration = duration,
                durationDescription = durationDescription,
                isDemoMode = state.isDemoMode,
                showCaptions = showCaptions,
                onToggleCaptions = {
                    haptics.selection()
                    showCaptions = !showCaptions
                },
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
                val orbSize = minOf(
                    260.dp,
                    maxWidth * 0.68f,
                    maxHeight * if (!micAllowed && !isTerminal) 0.30f else 0.44f
                ).coerceAtLeast(84.dp)
                val captionsMaxHeight = (maxHeight * 0.28f).coerceIn(64.dp, 180.dp)
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .verticalScroll(rememberScrollState())
                        .heightIn(min = maxHeight),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.Center
                ) {
                    AidenLiveVoiceOrb(
                        phase = state.phase,
                        isMuted = state.isMuted,
                        levelProvider = levelProvider ?: {
                            when {
                                state.isMuted -> 0f
                                state.phase == AidenLiveVoiceUiPhase.SPEAKING -> state.speakerLevel
                                else -> state.micLevel
                            }
                        },
                        modifier = Modifier
                            .size(orbSize)
                            .testTag(AidenLiveVoiceCallTags.ORB)
                    )
                    Spacer(Modifier.height(10.dp))
                    Text(
                        text = statusText,
                        style = MaterialTheme.typography.titleMedium,
                        fontWeight = FontWeight.Medium,
                        color = statusColor,
                        textAlign = TextAlign.Center,
                        modifier = Modifier
                            .testTag(AidenLiveVoiceCallTags.STATUS)
                            .semantics { liveRegion = LiveRegionMode.Polite }
                    )
                    if (state.phase == AidenLiveVoiceUiPhase.SPEAKING && micAllowed) {
                        Spacer(Modifier.height(4.dp))
                        Text(
                            text = stringResource(R.string.live_voice_interrupt_hint),
                            style = MaterialTheme.typography.bodySmall,
                            color = palette.secondary,
                            textAlign = TextAlign.Center,
                            modifier = Modifier.testTag(AidenLiveVoiceCallTags.INTERRUPT_HINT)
                        )
                    }
                    when {
                        isTerminal -> {
                            Spacer(Modifier.height(10.dp))
                            val detailRes = aidenLiveVoiceTerminalDetailRes(
                                phase = state.phase,
                                statusDetailRes = state.statusDetailRes
                                    ?: aidenLiveVoiceStatusDetailResForMessage(state.errorMessage),
                                errorMessage = state.errorMessage
                            )
                            val terminalMessage = if (detailRes != null) {
                                stringResource(detailRes)
                            } else {
                                state.errorMessage?.trim().orEmpty()
                            }
                            AidenLiveVoiceTerminalCard(
                                isError = state.phase == AidenLiveVoiceUiPhase.ERROR,
                                message = terminalMessage.takeIf { it.isNotEmpty() },
                                modifier = Modifier.fillMaxWidth()
                            )
                        }
                        showsStartCard -> {
                            Spacer(Modifier.height(10.dp))
                            AidenLiveVoiceStartCard(
                                onStart = { actions.onStartCall.invoke() },
                                modifier = Modifier.fillMaxWidth()
                            )
                        }
                        !micAllowed -> {
                            Spacer(Modifier.height(10.dp))
                            AidenLiveVoicePermissionCard(
                                blocked = micAccess == AidenLiveVoiceMicrophoneAccess.BLOCKED,
                                onAction = requestMicrophone,
                                modifier = Modifier.fillMaxWidth()
                            )
                        }
                        else -> {
                            if (state.phase.isLive && state.phase != AidenLiveVoiceUiPhase.SPEAKING) {
                                Spacer(Modifier.height(8.dp))
                                AidenLiveVoicePushToTalkToggle(
                                    checked = state.isPushToTalk,
                                    onToggle = {
                                        haptics.selection()
                                        actions.onTogglePushToTalk()
                                    },
                                    modifier = Modifier.testTag(AidenLiveVoiceCallTags.PTT_TOGGLE)
                                )
                            }
                            if (showCaptions && visibleCaptions.isNotEmpty()) {
                                Spacer(Modifier.height(10.dp))
                                AidenLiveVoiceCaptionsPanel(
                                    captions = visibleCaptions,
                                    maxHeight = captionsMaxHeight,
                                    modifier = Modifier.testTag(AidenLiveVoiceCallTags.CAPTIONS)
                                )
                            }
                        }
                    }
                }
            }

            if (isTerminal) {
                AidenLiveVoiceTerminalActions(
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
                    onToggleMute = {
                        haptics.selection()
                        actions.onToggleMute()
                    },
                    onToggleSpeakerphone = {
                        haptics.selection()
                        actions.onToggleSpeakerphone()
                    },
                    onPushToTalkPress = {
                        haptics.impactLight()
                        actions.onPushToTalkPress()
                    },
                    onPushToTalkRelease = actions.onPushToTalkRelease,
                    onInterrupt = {
                        haptics.selection()
                        actions.onInterrupt()
                    },
                    onEndCall = {
                        haptics.warning()
                        actions.onEndCall()
                    }
                )
            }
        }
        if (showAbout) {
            AidenLiveVoiceAboutDialog(onDismiss = { showAbout = false })
        }
    }
}

@Composable
private fun AidenLiveVoiceTopBar(
    title: String,
    subtitle: String,
    duration: String,
    durationDescription: String,
    isDemoMode: Boolean,
    showCaptions: Boolean,
    onToggleCaptions: () -> Unit,
    onClose: () -> Unit,
    onShowAbout: () -> Unit
) {
    val palette = AidenTheme.palette
    val closeLabel = stringResource(R.string.live_voice_close_cd)
    val captionsLabel = stringResource(
        if (showCaptions) R.string.live_voice_captions_hide_cd else R.string.live_voice_captions_show_cd
    )
    val demoLabel = stringResource(R.string.live_voice_demo_chip)

    Column(
        modifier = Modifier.fillMaxWidth(),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(4.dp)
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically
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
            Column(
                modifier = Modifier
                    .weight(1f)
                    .padding(horizontal = 6.dp),
                horizontalAlignment = Alignment.CenterHorizontally
            ) {
                Text(
                    text = title,
                    style = MaterialTheme.typography.titleMedium,
                    fontWeight = FontWeight.SemiBold,
                    color = palette.foreground,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    textAlign = TextAlign.Center,
                    modifier = Modifier
                        .fillMaxWidth()
                        .testTag(AidenLiveVoiceCallTags.TITLE)
                        .semantics { heading() }
                )
                if (subtitle.isNotEmpty()) {
                    Text(
                        text = subtitle,
                        style = MaterialTheme.typography.bodySmall,
                        color = palette.secondary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        textAlign = TextAlign.Center,
                        modifier = Modifier
                            .fillMaxWidth()
                            .testTag(AidenLiveVoiceCallTags.SUBTITLE)
                    )
                }
            }
            AidenLiveVoiceRoundButton(
                icon = Icons.Outlined.Info,
                contentDescription = stringResource(R.string.live_voice_about_title),
                onClick = onShowAbout,
                modifier = Modifier.testTag(AidenLiveVoiceCallTags.ABOUT),
                coverSize = 48.dp,
                visualSize = 44.dp,
                iconSize = 20.dp
            )
            AidenLiveVoiceRoundButton(
                icon = if (showCaptions) Icons.Outlined.Subtitles else Icons.Outlined.SubtitlesOff,
                contentDescription = captionsLabel,
                onClick = onToggleCaptions,
                modifier = Modifier.testTag(AidenLiveVoiceCallTags.CAPTIONS_TOGGLE),
                isOn = showCaptions,
                coverSize = 48.dp,
                visualSize = 44.dp,
                iconSize = 20.dp
            )
        }
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp)
        ) {
            if (isDemoMode) {
                Surface(
                    shape = CircleShape,
                    color = palette.accent.copy(alpha = 0.12f),
                    modifier = Modifier
                        .testTag(AidenLiveVoiceCallTags.DEMO)
                        .clearAndSetSemantics { contentDescription = demoLabel }
                ) {
                    Text(
                        text = demoLabel,
                        style = MaterialTheme.typography.labelSmall,
                        fontWeight = FontWeight.SemiBold,
                        color = palette.accentText,
                        maxLines = 1,
                        modifier = Modifier.padding(horizontal = 8.dp, vertical = 2.dp)
                    )
                }
            }
            Surface(
                shape = CircleShape,
                color = palette.foreground.copy(alpha = 0.08f),
                modifier = Modifier
                    .testTag(AidenLiveVoiceCallTags.DURATION)
                    .clearAndSetSemantics { contentDescription = durationDescription }
            ) {
                Text(
                    text = duration,
                    style = MaterialTheme.typography.labelSmall,
                    fontWeight = FontWeight.SemiBold,
                    color = palette.foreground,
                    maxLines = 1,
                    modifier = Modifier.padding(horizontal = 8.dp, vertical = 2.dp)
                )
            }
        }
    }
}

@Composable
private fun AidenLiveVoiceControlDock(
    state: AidenLiveVoiceScreenState,
    micAllowed: Boolean,
    onToggleMute: () -> Unit,
    onToggleSpeakerphone: () -> Unit,
    onPushToTalkPress: () -> Unit,
    onPushToTalkRelease: () -> Unit,
    onInterrupt: () -> Unit,
    onEndCall: () -> Unit
) {
    val mutedLabel = stringResource(if (state.isMuted) R.string.live_voice_unmute_cd else R.string.live_voice_mute_cd)
    val speakerLabel = stringResource(
        if (state.isSpeakerphoneOn) R.string.live_voice_use_earpiece_cd else R.string.live_voice_use_speaker_cd
    )
    val interruptLabel = stringResource(R.string.live_voice_interrupt_cd)
    val holdLabel = stringResource(
        if (state.isPushToTalkPressed) R.string.live_voice_talking else R.string.live_voice_hold_to_talk
    )
    val talkingLabel = stringResource(R.string.live_voice_talking)
    val endLabel = stringResource(R.string.live_voice_end_call_cd)
    val live = state.phase.isLive

    Row(
        modifier = Modifier
            .fillMaxWidth()
            .padding(top = 8.dp),
        horizontalArrangement = Arrangement.SpaceEvenly,
        verticalAlignment = Alignment.CenterVertically
    ) {
        AidenLiveVoiceRoundButton(
            icon = if (state.isMuted) Icons.Default.MicOff else Icons.Default.Mic,
            contentDescription = mutedLabel,
            onClick = onToggleMute,
            modifier = Modifier.testTag(AidenLiveVoiceCallTags.MUTE),
            isOn = state.isMuted,
            enabled = live && micAllowed
        )
        AidenLiveVoiceRoundButton(
            icon = if (state.isSpeakerphoneOn) Icons.Outlined.SpeakerPhone else Icons.Outlined.Headset,
            contentDescription = speakerLabel,
            onClick = onToggleSpeakerphone,
            modifier = Modifier.testTag(AidenLiveVoiceCallTags.SPEAKER),
            isOn = state.isSpeakerphoneOn,
            enabled = live
        )
        if (state.phase == AidenLiveVoiceUiPhase.SPEAKING) {
            AidenLiveVoiceRoundButton(
                icon = Icons.Default.Stop,
                contentDescription = interruptLabel,
                onClick = onInterrupt,
                modifier = Modifier.testTag(AidenLiveVoiceCallTags.INTERRUPT),
                enabled = true
            )
        } else if (state.isPushToTalk) {
            AidenLiveVoicePushToTalkButton(
                active = state.isPushToTalkPressed,
                enabled = live && micAllowed,
                contentDescription = holdLabel,
                stateDescription = if (state.isPushToTalkPressed) talkingLabel else null,
                onPress = onPushToTalkPress,
                onRelease = onPushToTalkRelease,
                modifier = Modifier.testTag(AidenLiveVoiceCallTags.PTT)
            )
        }
        AidenLiveVoiceRoundButton(
            icon = Icons.Default.CallEnd,
            contentDescription = endLabel,
            onClick = onEndCall,
            modifier = Modifier.testTag(AidenLiveVoiceCallTags.END),
            destructive = true,
            coverSize = 70.dp,
            visualSize = 64.dp,
            iconSize = 28.dp
        )
    }
}

@Composable
private fun AidenLiveVoiceTerminalActions(
    canRetry: Boolean,
    onRetry: () -> Unit,
    onDone: () -> Unit
) {
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .padding(top = 8.dp),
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

@Composable
private fun AidenLiveVoiceRoundButton(
    icon: ImageVector,
    contentDescription: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    isOn: Boolean = false,
    enabled: Boolean = true,
    destructive: Boolean = false,
    coverSize: Dp = 62.dp,
    visualSize: Dp = 56.dp,
    iconSize: Dp = 24.dp,
    stateDescription: String? = null
) {
    val palette = AidenTheme.palette
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    val shape = CircleShape
    val fill = when {
        destructive -> palette.dangerFill.fill
        isOn -> palette.foreground
        else -> palette.foreground.copy(alpha = if (enabled) 0.10f else 0.06f)
    }
    val contentColor = when {
        destructive -> palette.dangerFill.content
        isOn -> palette.canvas
        enabled -> palette.foreground
        else -> palette.foreground.copy(alpha = 0.38f)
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
                    if (stateDescription != null) this.stateDescription = stateDescription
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

@Composable
private fun AidenLiveVoicePushToTalkButton(
    active: Boolean,
    enabled: Boolean,
    contentDescription: String,
    stateDescription: String?,
    onPress: () -> Unit,
    onRelease: () -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    val scope = rememberCoroutineScope()
    val currentOnPress by rememberUpdatedState(onPress)
    val currentOnRelease by rememberUpdatedState(onRelease)
    var locallyPressed by remember { mutableStateOf(false) }
    val isActive = active || locallyPressed
    val shape = CircleShape
    val fill = if (isActive) palette.foreground else palette.foreground.copy(alpha = if (enabled) 0.10f else 0.06f)
    val contentColor = when {
        isActive -> palette.canvas
        enabled -> palette.foreground
        else -> palette.foreground.copy(alpha = 0.38f)
    }

    Box(
        modifier = modifier
            .size(62.dp)
            .then(if (focused) Modifier.border(2.dp, palette.focusRing, shape) else Modifier),
        contentAlignment = Alignment.Center
    ) {
        Box(
            modifier = Modifier
                .size(56.dp)
                .clip(shape)
                .background(fill)
                .tactilePress(interaction, targetScale = 0.94f)
                .indication(interaction, ripple())
                .focusable(enabled = enabled, interactionSource = interaction)
                .onKeyEvent { event ->
                    if (!enabled || event.type != KeyEventType.KeyDown) return@onKeyEvent false
                    when (event.key) {
                        Key.Enter, Key.NumPadEnter, Key.Spacebar -> {
                            if (event.nativeKeyEvent.repeatCount > 0) return@onKeyEvent true
                            if (isActive) currentOnRelease() else currentOnPress()
                            true
                        }
                        else -> false
                    }
                }
                .pointerInput(enabled) {
                    if (!enabled) return@pointerInput
                    awaitEachGesture {
                        val down = awaitFirstDown(requireUnconsumed = false)
                        val press = PressInteraction.Press(down.position)
                        scope.launch { interaction.emit(press) }
                        locallyPressed = true
                        currentOnPress()
                        try {
                            val up = waitForUpOrCancellation()
                            if (up != null) {
                                scope.launch { interaction.emit(PressInteraction.Release(press)) }
                            } else {
                                scope.launch { interaction.emit(PressInteraction.Cancel(press)) }
                            }
                        } finally {
                            locallyPressed = false
                            currentOnRelease()
                        }
                    }
                }
                .semantics {
                    role = Role.Button
                    this.contentDescription = contentDescription
                    if (stateDescription != null) this.stateDescription = stateDescription
                    if (!enabled) {
                        disabled()
                    }
                    onClick {
                        if (!enabled) return@onClick false
                        if (isActive) currentOnRelease() else currentOnPress()
                        true
                    }
                },
            contentAlignment = Alignment.Center
        ) {
            Icon(
                imageVector = Icons.Outlined.TouchApp,
                contentDescription = null,
                tint = contentColor,
                modifier = Modifier.size(24.dp)
            )
        }
    }
}

@Composable
private fun AidenLiveVoicePushToTalkToggle(
    checked: Boolean,
    onToggle: () -> Unit,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val interaction = remember { MutableInteractionSource() }
    val focused by interaction.collectIsFocusedAsState()
    val shape = CircleShape
    val label = stringResource(R.string.live_voice_push_to_talk)
    val fill = if (checked) palette.accent.copy(alpha = 0.12f) else palette.foreground.copy(alpha = 0.06f)
    val contentColor = if (checked) palette.accentText else palette.foreground

    Box(
        modifier = modifier
            .heightIn(min = AidenUi.MinimumTouchTarget)
            .clip(shape)
            .background(fill)
            .tactilePress(interaction, targetScale = 0.98f)
            .then(if (focused) Modifier.border(2.dp, palette.focusRing, shape) else Modifier)
            .toggleable(
                value = checked,
                enabled = true,
                role = Role.Switch,
                interactionSource = interaction,
                indication = ripple(),
                onValueChange = { onToggle() }
            )
            .semantics { contentDescription = label }
            .padding(horizontal = 12.dp, vertical = 8.dp),
        contentAlignment = Alignment.Center
    ) {
        Row(
            modifier = Modifier.clearAndSetSemantics {},
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp)
        ) {
            Icon(
                imageVector = Icons.Outlined.TouchApp,
                contentDescription = null,
                tint = contentColor,
                modifier = Modifier.size(16.dp)
            )
            Text(
                text = label,
                style = MaterialTheme.typography.labelMedium,
                fontWeight = FontWeight.SemiBold,
                color = contentColor,
                maxLines = 1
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
private fun AidenLiveVoiceAboutDialog(onDismiss: () -> Unit) {
    val palette = AidenTheme.palette
    AlertDialog(
        onDismissRequest = onDismiss,
        shape = AidenShape.Dialog,
        containerColor = palette.raised,
        titleContentColor = palette.foreground,
        textContentColor = palette.secondary,
        title = {
            Text(
                text = stringResource(R.string.live_voice_about_title),
                style = MaterialTheme.typography.titleLarge,
                fontWeight = FontWeight.Bold
            )
        },
        text = {
            Text(
                text = stringResource(R.string.live_voice_about_body),
                style = MaterialTheme.typography.bodyMedium,
                color = palette.secondary
            )
        },
        confirmButton = {
            AidenDialogConfirmButton(
                text = stringResource(R.string.action_close),
                onClick = onDismiss
            )
        },
        modifier = Modifier.testTag(AidenLiveVoiceCallTags.ABOUT_DIALOG)
    )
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
private fun AidenLiveVoiceTerminalCard(
    isError: Boolean,
    message: String?,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val text = message ?: stringResource(
        if (isError) R.string.live_voice_error_default else R.string.live_voice_ended_default
    )
    val tint = if (isError) palette.dangerText else palette.secondary

    Surface(
        shape = MaterialTheme.shapes.large,
        color = palette.raised,
        modifier = modifier.testTag(AidenLiveVoiceCallTags.TERMINAL_MESSAGE)
    ) {
        Column(
            modifier = Modifier.padding(16.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(6.dp)
        ) {
            Icon(
                imageVector = if (isError) Icons.Outlined.ErrorOutline else Icons.Default.CallEnd,
                contentDescription = null,
                tint = tint,
                modifier = Modifier.size(24.dp)
            )
            Text(
                text = text,
                style = MaterialTheme.typography.bodyMedium,
                color = tint,
                textAlign = TextAlign.Center,
                modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite }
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
                .padding(horizontal = 16.dp, vertical = 14.dp),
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
    val labelColor = if (caption.isUser) palette.accentText else palette.secondary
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
            color = labelColor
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
