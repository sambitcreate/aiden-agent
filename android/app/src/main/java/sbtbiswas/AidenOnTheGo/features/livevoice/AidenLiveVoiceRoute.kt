package sbtbiswas.AidenOnTheGo.features.livevoice

import android.Manifest
import android.app.Activity
import android.content.Context
import android.content.ContextWrapper
import android.content.pm.PackageManager
import androidx.annotation.StringRes
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.res.stringResource
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.ViewModel
import androidx.lifecycle.compose.LifecycleEventEffect
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import java.util.UUID
import java.util.concurrent.atomic.AtomicBoolean
import kotlinx.coroutines.flow.MutableStateFlow
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.features.demo.AidenDemoSession
import sbtbiswas.AidenOnTheGo.features.remote.AidenHostRegistry
import sbtbiswas.AidenOnTheGo.features.remote.AidenHostSummaryState
import sbtbiswas.AidenOnTheGo.features.remote.AidenRemoteCoordinator
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteLiveVoiceTransport
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme

/** Maps a typed call failure or ending to its localized terminal copy. */
@StringRes
fun aidenLiveVoiceFailureStringRes(failureKind: AidenLiveVoiceFailureKind): Int = when (failureKind) {
    AidenLiveVoiceFailureKind.NONE -> R.string.live_voice_ended_default
    AidenLiveVoiceFailureKind.PERMISSION_DENIED -> R.string.live_voice_permission_blocked
    AidenLiveVoiceFailureKind.MICROPHONE_UNAVAILABLE -> R.string.live_voice_error_mic_unavailable
    AidenLiveVoiceFailureKind.CONNECTION_LOST -> R.string.live_voice_error_connection_lost
    AidenLiveVoiceFailureKind.MICROPHONE_STOPPED -> R.string.live_voice_error_mic_stopped
    AidenLiveVoiceFailureKind.NOT_CONNECTED -> R.string.live_voice_error_not_connected
    AidenLiveVoiceFailureKind.UNAVAILABLE -> R.string.live_voice_error_unavailable
    AidenLiveVoiceFailureKind.REVOKED -> R.string.live_voice_error_revoked
    AidenLiveVoiceFailureKind.START_FAILED -> R.string.live_voice_error_start_failed
    AidenLiveVoiceFailureKind.TIME_LIMIT -> R.string.live_voice_ended_time_limit
    AidenLiveVoiceFailureKind.HOST_ENDED -> R.string.live_voice_ended_host
    AidenLiveVoiceFailureKind.AUDIO_INTERRUPTED -> R.string.live_voice_error_audio_interrupted
}

/**
 * Adapts the call controller's state into the immutable UI model rendered by
 * [AidenLiveVoiceCallScreen]. Kept pure so every phase and control state can be
 * exercised without Android audio or networking.
 */
fun aidenLiveVoiceScreenState(
    state: AidenLiveVoiceCallState,
    isDemoMode: Boolean,
    isPushToTalkPressed: Boolean = false,
    isReadyToStart: Boolean = false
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
    isPausedBySystem = state.isPausedBySystem,
    offersCamera = state.offersCamera,
    isSpeakerphoneOn = state.isSpeakerphoneOn,
    isPushToTalk = state.isPushToTalk,
    isPushToTalkPressed = isPushToTalkPressed && state.isPushToTalk,
    isDemoMode = isDemoMode,
    isReadyToStart = isReadyToStart,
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
    statusDetailRes = if (
        (state.phase == AidenLiveVoicePhase.ENDED || state.phase == AidenLiveVoicePhase.ERROR) &&
        state.errorMessage.isNullOrBlank()
    ) {
        aidenLiveVoiceFailureStringRes(state.failureKind)
    } else {
        null
    },
    canRetry = state.canRetry,
    micLevel = state.micLevel,
    speakerLevel = state.speakerLevel
)

/**
 * Keeps the display awake while a Live Voice call is live (connecting, listening,
 * thinking, speaking, reconnecting, or transiently paused by system focus) so
 * screen timeout does not trigger `ON_STOP` and drop the call.
 */
internal fun aidenLiveVoiceShouldKeepScreenOn(state: AidenLiveVoiceCallState): Boolean =
    state.phase.isLive

/** Convenience extension for call-state to screen-state adaptation. */
fun AidenLiveVoiceCallState.toAidenLiveVoiceScreenState(
    isDemoMode: Boolean,
    isPushToTalkPressed: Boolean = false,
    isReadyToStart: Boolean = false
): AidenLiveVoiceScreenState = aidenLiveVoiceScreenState(
    this,
    isDemoMode,
    isPushToTalkPressed,
    isReadyToStart
)

/**
 * Keeps one Live call alive across configuration changes. The controller is
 * closed when the route leaves (not on rotation) and when the ViewModel is
 * cleared; returning to the background ends the call so AudioRecord releases.
 */
class AidenLiveVoiceCallViewModel : ViewModel() {
    private var activeKey: String? = null
    private var activeController: AidenLiveVoiceCallController? = null

    fun controllerFor(
        key: String,
        create: () -> AidenLiveVoiceCallController?
    ): AidenLiveVoiceCallController? {
        if (activeKey == key) return activeController
        val previous = activeController
        activeController = null
        activeKey = key
        previous?.close()
        activeController = create()
        return activeController
    }

    fun closeController(controller: AidenLiveVoiceCallController?) {
        if (controller == null) return
        if (activeController === controller) {
            activeController = null
            activeKey = null
        }
        controller.close()
    }

    fun closeActiveController() {
        val controller = activeController ?: return
        activeController = null
        activeKey = null
        controller.close()
    }

    override fun onCleared() {
        val controller = activeController
        activeController = null
        activeKey = null
        controller?.close()
    }
}

/**
 * Full-screen Live Voice destination. Demo Mode uses the isolated scripted pair;
 * production pairs the call controller with the target computer's pinned client
 * and the hardware audio engine. Only an explicit in-app tap (or Demo) starts the
 * microphone on open; external deep links wait for the Start Live Voice CTA.
 */
@Composable
fun AidenLiveVoiceRoute(
    instanceId: String?,
    chatId: String?,
    botId: String?,
    coordinator: AidenRemoteCoordinator,
    hostRegistry: AidenHostRegistry?,
    demoSession: AidenDemoSession?,
    onNavigateBack: () -> Unit,
    autoStart: Boolean = false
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
    val entryKey = rememberSaveable { UUID.randomUUID().toString() }
    val controllerSourceKey = when {
        demoSession != null -> "demo:${System.identityHashCode(demoSession)}"
        client != null -> "remote:${System.identityHashCode(client)}"
        else -> "none"
    }
    val callViewModel: AidenLiveVoiceCallViewModel = viewModel(key = "live-voice:$entryKey")
    val controller = callViewModel.controllerFor(
        key = "$entryKey|${targetInstanceId.orEmpty()}|${chatId.orEmpty()}|${botId.orEmpty()}|$controllerSourceKey"
    ) {
        val pair = demoSession?.createLiveVoicePair()
            ?: client?.let { AidenRemoteLiveVoiceTransport(it) to AndroidAidenLiveVoiceAudioEngine(appContext) }
        pair?.let { (transport, audio) -> AidenLiveVoiceCallController(transport, audio) }
    }

    val disposeContext by rememberUpdatedState(context)
    DisposableEffect(callViewModel) {
        onDispose {
            if (disposeContext.findActivity()?.isChangingConfigurations != true) {
                callViewModel.closeActiveController()
            }
        }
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
    LifecycleEventEffect(Lifecycle.Event.ON_STOP) {
        if (!(context.findActivity()?.isChangingConfigurations == true)) {
            controller?.endCall()
        }
    }
    var pushToTalkPressed by remember { mutableStateOf(false) }

    val fallbackCallState = remember { MutableStateFlow(AidenLiveVoiceCallState()) }
    val callState by (controller?.state ?: fallbackCallState).collectAsStateWithLifecycle()
    val view = LocalView.current
    val isCallLive = aidenLiveVoiceShouldKeepScreenOn(callState)
    DisposableEffect(view, isCallLive) {
        view.keepScreenOn = isCallLive
        onDispose {
            view.keepScreenOn = false
        }
    }
    val canStart = isDemoMode || microphoneGranted
    LaunchedEffect(controller, canStart, autoStart, isDemoMode) {
        if (controller == null || !canStart) return@LaunchedEffect
        if (!autoStart && !isDemoMode) return@LaunchedEffect
        if (controller.state.value.phase == AidenLiveVoicePhase.IDLE) {
            controller.startCall(machineName = machineName, targetTitle = targetTitle)
        }
    }
    LaunchedEffect(callState.phase) {
        if (!callState.phase.isLive) pushToTalkPressed = false
    }

    val departing = remember(callViewModel) { AtomicBoolean(false) }
    val latestOnNavigateBack by rememberUpdatedState(onNavigateBack)
    fun leaveRoute() {
        if (!departing.compareAndSet(false, true)) return
        callViewModel.closeController(controller)
        latestOnNavigateBack()
    }

    val unavailableMessage = stringResource(R.string.live_voice_error_default)
    val adapted = if (controller != null) {
        aidenLiveVoiceScreenState(
            state = callState,
            isDemoMode = isDemoMode,
            isPushToTalkPressed = pushToTalkPressed,
            isReadyToStart = !autoStart && !isDemoMode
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
        onSendFrame = { jpeg -> controller?.sendFrame(jpeg) },
        onRetry = {
            controller?.let { active ->
                if (!active.state.value.phase.isLive) {
                    val waitingForManualStart = !autoStart && !isDemoMode &&
                        active.state.value.phase == AidenLiveVoicePhase.IDLE
                    if (!waitingForManualStart) {
                        active.startCall(machineName = machineName, targetTitle = targetTitle)
                    }
                }
            }
        },
        onStartCall = {
            controller?.let { active ->
                if (active.state.value.phase == AidenLiveVoicePhase.IDLE) {
                    active.startCall(machineName = machineName, targetTitle = targetTitle)
                }
            }
        },
        onEndCall = {
            controller?.endCall()
            leaveRoute()
        },
        onDismiss = { leaveRoute() }
    )

    val darkConfig = aidenLiveVoiceDarkAppearanceConfig(AidenTheme.config)
    AidenTheme(config = darkConfig) {
        AidenLiveVoiceCallScreen(
            state = screenState,
            actions = actions,
            levelProvider = { controller?.activeLevel() ?: 0f }
        )
    }
}

private fun Context.findActivity(): Activity? =
    generateSequence(this) { (it as? ContextWrapper)?.baseContext }
        .filterIsInstance<Activity>()
        .firstOrNull()
