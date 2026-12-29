package sbtbiswas.AidenOnTheGo.features.livevoice

import android.Manifest
import android.content.pm.PackageManager
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleEventEffect
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.flow.MutableStateFlow
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.features.demo.AidenDemoSession
import sbtbiswas.AidenOnTheGo.features.remote.AidenHostRegistry
import sbtbiswas.AidenOnTheGo.features.remote.AidenHostSummaryState
import sbtbiswas.AidenOnTheGo.features.remote.AidenRemoteCoordinator
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteLiveVoiceTransport

/**
 * Adapts the call controller's state into the immutable UI model rendered by
 * [AidenLiveVoiceCallScreen]. Kept pure so every phase and control state can be
 * exercised without Android audio or networking.
 */
fun aidenLiveVoiceScreenState(
    state: AidenLiveVoiceCallState,
    isDemoMode: Boolean,
    isPushToTalkPressed: Boolean = false
): AidenLiveVoiceScreenState = AidenLiveVoiceScreenState(
    phase = when (state.phase) {
        AidenLiveVoicePhase.IDLE -> AidenLiveVoiceUiPhase.IDLE
        AidenLiveVoicePhase.CONNECTING -> AidenLiveVoiceUiPhase.CONNECTING
        AidenLiveVoicePhase.LISTENING -> AidenLiveVoiceUiPhase.LISTENING
        AidenLiveVoicePhase.THINKING -> AidenLiveVoiceUiPhase.THINKING
        AidenLiveVoicePhase.SPEAKING -> AidenLiveVoiceUiPhase.SPEAKING
        AidenLiveVoicePhase.RECONNECTING -> AidenLiveVoiceUiPhase.RECONNECTING
        AidenLiveVoicePhase.ENDED -> AidenLiveVoiceUiPhase.ENDED
        AidenLiveVoicePhase.ERROR -> AidenLiveVoiceUiPhase.ERROR
    },
    targetTitle = state.targetTitle,
    machineName = state.machineName,
    subtitle = "",
    isMuted = state.isMuted,
    isSpeakerphoneOn = state.isSpeakerphoneOn,
    isPushToTalk = state.isPushToTalk,
    isPushToTalkPressed = isPushToTalkPressed && state.isPushToTalk,
    isDemoMode = isDemoMode,
    captions = state.captions.map { caption ->
        AidenLiveVoiceUiCaption(
            id = caption.id.toString(),
            isUser = caption.speaker == AidenLiveVoiceSpeaker.USER,
            text = caption.text,
            isFinal = caption.isFinal
        )
    },
    elapsedSeconds = state.elapsedSeconds.toLong(),
    errorMessage = state.errorMessage,
    canRetry = state.canRetry,
    micLevel = state.micLevel,
    speakerLevel = state.speakerLevel
)

/** Convenience extension for call-state to screen-state adaptation. */
fun AidenLiveVoiceCallState.toAidenLiveVoiceScreenState(
    isDemoMode: Boolean,
    isPushToTalkPressed: Boolean = false
): AidenLiveVoiceScreenState = aidenLiveVoiceScreenState(this, isDemoMode, isPushToTalkPressed)

/**
 * Full-screen Live Voice destination. Demo Mode uses the isolated scripted pair;
 * production pairs the call controller with the target computer's pinned client
 * and the hardware audio engine. The call starts on open once the microphone is
 * available and always closes when the route leaves composition.
 */
@Composable
fun AidenLiveVoiceRoute(
    instanceId: String?,
    chatId: String?,
    botId: String?,
    coordinator: AidenRemoteCoordinator,
    hostRegistry: AidenHostRegistry?,
    demoSession: AidenDemoSession?,
    onNavigateBack: () -> Unit
) {
    val context = LocalContext.current
    val appContext = context.applicationContext
    val installations by coordinator.installationStore.installations.collectAsStateWithLifecycle()
    val activeInstallationId by coordinator.installationStore.activeInstallationId.collectAsStateWithLifecycle()
    val activeClient by coordinator.client.collectAsStateWithLifecycle()
    val fallbackHostStates = remember { MutableStateFlow<List<AidenHostSummaryState>>(emptyList()) }
    val hostStates by (hostRegistry?.hostStates ?: fallbackHostStates).collectAsStateWithLifecycle()

    val targetInstanceId = instanceId ?: activeInstallationId ?: coordinator.activeInstanceId
    val installation = installations.firstOrNull { it.id == targetInstanceId }
    val hostState = hostStates.firstOrNull { it.instanceId == targetInstanceId }
    val client = if (demoSession != null) {
        null
    } else {
        hostRegistry?.connection(targetInstanceId.orEmpty())?.client
            ?: activeClient?.takeIf { coordinator.activeInstanceId == targetInstanceId }
    }

    val fallbackTitle = stringResource(R.string.live_voice_title)
    val resolvedTitle = remember(targetInstanceId, chatId, botId, hostState) {
        val chatTitle = chatId?.let { id -> hostState?.chats?.firstOrNull { it.id == id }?.title }
        val botTitle = botId?.let { id -> hostState?.bots?.firstOrNull { it.id == id }?.name }
        sequenceOf(chatTitle, botTitle)
            .mapNotNull { it?.trim()?.takeIf { text -> text.isNotEmpty() } }
            .firstOrNull()
    }
    val targetTitle = resolvedTitle ?: fallbackTitle
    val machineName = hostState?.installation?.name?.trim()?.takeIf { it.isNotEmpty() }
        ?: installation?.name?.trim().orEmpty()

    val isDemoMode = demoSession != null
    val liveVoicePair = remember(demoSession, targetInstanceId, client, appContext) {
        demoSession?.createLiveVoicePair()
            ?: client?.let { AidenRemoteLiveVoiceTransport(it) to AndroidAidenLiveVoiceAudioEngine(appContext) }
    }
    val controller = remember(liveVoicePair) {
        liveVoicePair?.let { (transport, audio) -> AidenLiveVoiceCallController(transport, audio) }
    }
    DisposableEffect(controller) {
        onDispose { controller?.close() }
    }

    var microphoneGranted by remember {
        mutableStateOf(
            ContextCompat.checkSelfPermission(appContext, Manifest.permission.RECORD_AUDIO) ==
                PackageManager.PERMISSION_GRANTED
        )
    }
    LifecycleEventEffect(Lifecycle.Event.ON_RESUME) {
        microphoneGranted = ContextCompat.checkSelfPermission(appContext, Manifest.permission.RECORD_AUDIO) ==
            PackageManager.PERMISSION_GRANTED
    }
    var pushToTalkPressed by remember { mutableStateOf(false) }

    val fallbackCallState = remember { MutableStateFlow(AidenLiveVoiceCallState()) }
    val callState by (controller?.state ?: fallbackCallState).collectAsStateWithLifecycle()
    val canStart = isDemoMode || microphoneGranted
    LaunchedEffect(controller, canStart) {
        if (controller == null || !canStart) return@LaunchedEffect
        if (controller.state.value.phase == AidenLiveVoicePhase.IDLE) {
            controller.startCall(machineName = machineName, targetTitle = targetTitle)
        }
    }
    LaunchedEffect(callState.phase) {
        if (!callState.phase.isLive) pushToTalkPressed = false
    }

    val unavailableMessage = stringResource(R.string.live_voice_error_default)
    val adapted = if (controller != null) {
        aidenLiveVoiceScreenState(
            state = callState,
            isDemoMode = isDemoMode,
            isPushToTalkPressed = pushToTalkPressed
        )
    } else {
        AidenLiveVoiceScreenState(
            phase = AidenLiveVoiceUiPhase.ERROR,
            targetTitle = targetTitle,
            machineName = machineName,
            isDemoMode = isDemoMode,
            errorMessage = unavailableMessage,
            canRetry = false
        )
    }
    val screenState = adapted.copy(
        targetTitle = resolvedTitle ?: adapted.targetTitle.ifBlank { targetTitle },
        machineName = adapted.machineName.ifBlank { machineName }
    )
    val actions = AidenLiveVoiceScreenActions(
        onToggleMute = { controller?.toggleMute() },
        onToggleSpeakerphone = { controller?.toggleSpeakerphone() },
        onTogglePushToTalk = {
            controller?.let { active -> active.setPushToTalk(!active.state.value.isPushToTalk) }
        },
        onPushToTalkPress = {
            pushToTalkPressed = true
            controller?.beginPushToTalk()
        },
        onPushToTalkRelease = {
            pushToTalkPressed = false
            controller?.endPushToTalk()
        },
        onInterrupt = { controller?.interrupt() },
        onRetry = {
            if (controller != null && !controller.state.value.phase.isLive) {
                controller.startCall(machineName = machineName, targetTitle = targetTitle)
            }
        },
        onEndCall = { controller?.endCall() },
        onDismiss = onNavigateBack
    )

    AidenLiveVoiceCallScreen(
        state = screenState,
        actions = actions
    )
}
