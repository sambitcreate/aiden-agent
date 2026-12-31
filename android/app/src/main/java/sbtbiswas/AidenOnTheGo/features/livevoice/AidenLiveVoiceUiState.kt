package sbtbiswas.AidenOnTheGo.features.livevoice

import androidx.annotation.StringRes
import sbtbiswas.AidenOnTheGo.R
import sbtbiswas.AidenOnTheGo.config.AidenAppearanceConfig
import sbtbiswas.AidenOnTheGo.config.AidenAppearanceMode
import java.util.Locale
import kotlin.math.max
import kotlin.math.roundToInt

/** The phase a Live Voice call is in, independent of the transport/audio implementation. */
enum class AidenLiveVoiceUiPhase {
    IDLE,
    CONNECTING,
    LISTENING,
    THINKING,
    SPEAKING,
    RECONNECTING,
    ENDED,
    ERROR;

    /** Connected, or working to connect: the call is still running and the controls stay live. */
    val isLive: Boolean
        get() = this == CONNECTING ||
            this == LISTENING ||
            this == THINKING ||
            this == SPEAKING ||
            this == RECONNECTING

    /** The session is connected and actively exchanging voice. */
    val isConnected: Boolean
        get() = this == LISTENING || this == THINKING || this == SPEAKING

    /** The call has stopped and the screen offers Close and Call again. */
    val isTerminal: Boolean
        get() = this == ENDED || this == ERROR
}

/** One live caption line: the person's words or Aiden's reply, final or still updating. */
data class AidenLiveVoiceUiCaption(
    val id: String,
    val isUser: Boolean,
    val text: String,
    val isFinal: Boolean = true
)

/**
 * Everything the full-screen Live Voice call renders. Phase 4 Glue adapts the call
 * controller's state into this immutable model; the UI itself never touches networking or audio.
 */
data class AidenLiveVoiceScreenState(
    val phase: AidenLiveVoiceUiPhase = AidenLiveVoiceUiPhase.IDLE,
    val targetTitle: String = "",
    val machineName: String = "",
    val subtitle: String = "",
    val isMuted: Boolean = false,
    val isPausedBySystem: Boolean = false,
    val offersCamera: Boolean = false,
    val isSpeakerphoneOn: Boolean = true,
    val isPushToTalk: Boolean = false,
    val isPushToTalkPressed: Boolean = false,
    val isDemoMode: Boolean = false,
    val isReadyToStart: Boolean = false,
    val captions: List<AidenLiveVoiceUiCaption> = emptyList(),
    val elapsedSeconds: Long = 0L,
    val errorMessage: String? = null,
    @param:StringRes val statusDetailRes: Int? = null,
    val canRetry: Boolean = true,
    val micLevel: Float = 0f,
    val speakerLevel: Float = 0f
)

/** Every action the Live Voice call screen can raise. */
data class AidenLiveVoiceScreenActions(
    val onToggleMute: () -> Unit = {},
    val onToggleSpeakerphone: () -> Unit = {},
    val onTogglePushToTalk: () -> Unit = {},
    val onPushToTalkPress: () -> Unit = {},
    val onPushToTalkRelease: () -> Unit = {},
    val onInterrupt: () -> Unit = {},
    val onSendFrame: (ByteArray) -> Unit = {},
    val onRetry: () -> Unit = {},
    val onStartCall: (() -> Unit)? = null,
    val onEndCall: () -> Unit = {},
    val onDismiss: () -> Unit = {}
)

/** Forces dark mode for Live Voice while keeping the user's preset, contrast, font size and Reduce Motion. */
fun aidenLiveVoiceDarkAppearanceConfig(config: AidenAppearanceConfig): AidenAppearanceConfig =
    config.copy(mode = AidenAppearanceMode.DARK)

/** Target pixel dimensions for a Live Voice camera frame, capping the long side to [maxLongSide]. */
fun aidenLiveVoiceFrameTargetSize(
    width: Int,
    height: Int,
    maxLongSide: Int = 1_024
): Pair<Int, Int> {
    if (width <= 0 || height <= 0 || maxLongSide <= 0) return 0 to 0
    val longSide = max(width, height)
    if (longSide <= maxLongSide) return width to height
    val scale = maxLongSide.toFloat() / longSide.toFloat()
    return max(1, (width * scale).roundToInt()) to max(1, (height * scale).roundToInt())
}

/** Microphone permission state derived from Android's grant and rationale flags. */
enum class AidenLiveVoiceMicrophoneAccess { GRANTED, REQUESTABLE, BLOCKED }

/**
 * Maps the microphone permission state onto the flow the call screen offers. Once Aiden has
 * asked and Android no longer offers a rationale, the system dialog will not appear again and
 * the only way forward is the app's settings page.
 */
fun aidenLiveVoiceMicrophoneAccess(
    granted: Boolean,
    askedBefore: Boolean,
    showRationale: Boolean
): AidenLiveVoiceMicrophoneAccess = when {
    granted -> AidenLiveVoiceMicrophoneAccess.GRANTED
    askedBefore && !showRationale -> AidenLiveVoiceMicrophoneAccess.BLOCKED
    else -> AidenLiveVoiceMicrophoneAccess.REQUESTABLE
}

/** Formats a call duration as `MM:SS` under an hour and `H:MM:SS` from an hour on. */
fun aidenFormatLiveVoiceDuration(elapsedSeconds: Long): String {
    val total = elapsedSeconds.coerceAtLeast(0L)
    val hours = total / 3_600L
    val minutes = (total % 3_600L) / 60L
    val seconds = total % 60L
    return if (hours > 0L) {
        String.format(Locale.US, "%d:%02d:%02d", hours, minutes, seconds)
    } else {
        String.format(Locale.US, "%02d:%02d", minutes, seconds)
    }
}

/** The status caption for a phase, with system-pause then mute winning over active listening/speaking. */
@StringRes
fun aidenLiveVoiceStatusLabelRes(
    phase: AidenLiveVoiceUiPhase,
    isMuted: Boolean,
    isReadyToStart: Boolean = false,
    isPausedBySystem: Boolean = false
): Int = when (phase) {
    AidenLiveVoiceUiPhase.IDLE ->
        if (isReadyToStart) R.string.live_voice_status_ready else R.string.live_voice_status_connecting
    AidenLiveVoiceUiPhase.CONNECTING -> R.string.live_voice_status_connecting
    AidenLiveVoiceUiPhase.RECONNECTING -> R.string.live_voice_status_reconnecting
    AidenLiveVoiceUiPhase.LISTENING -> when {
        isPausedBySystem -> R.string.live_voice_status_paused_by_system
        isMuted -> R.string.live_voice_status_muted
        else -> R.string.live_voice_status_listening
    }
    AidenLiveVoiceUiPhase.THINKING -> when {
        isPausedBySystem -> R.string.live_voice_status_paused_by_system
        isMuted -> R.string.live_voice_status_muted
        else -> R.string.live_voice_status_thinking
    }
    AidenLiveVoiceUiPhase.SPEAKING -> when {
        isPausedBySystem -> R.string.live_voice_status_paused_by_system
        isMuted -> R.string.live_voice_status_muted
        else -> R.string.live_voice_status_speaking
    }
    AidenLiveVoiceUiPhase.ENDED -> R.string.live_voice_status_ended
    AidenLiveVoiceUiPhase.ERROR -> R.string.live_voice_status_error
}

/**
 * Formats the top-bar subtitle from an explicit subtitle or the machine name. The fallback
 * reads `Voice · <machine>` rather than repeating the call's target title.
 */
fun aidenLiveVoiceSubtitle(
    subtitle: String,
    machineName: String,
    format: String
): String {
    val explicit = subtitle.trim()
    if (explicit.isNotEmpty()) return explicit
    val machine = machineName.trim()
    if (machine.isEmpty()) return ""
    return String.format(Locale.getDefault(), format, machine)
}

/** True when the screen is idle in a real call, has the microphone, and waits for a tap. */
fun aidenLiveVoiceShowsStartCard(
    phase: AidenLiveVoiceUiPhase,
    isDemoMode: Boolean,
    isReadyToStart: Boolean,
    micAllowed: Boolean
): Boolean = phase == AidenLiveVoiceUiPhase.IDLE &&
    !isDemoMode &&
    isReadyToStart &&
    micAllowed

/**
 * Maps a call-layer terminal reason onto localized copy. Reasons without dedicated copy return
 * null so the screen can fall back to the message or the generic default.
 */
@StringRes
fun aidenLiveVoiceStatusDetailResFor(reason: String?): Int? =
    when (reason?.trim()?.lowercase(Locale.US)) {
        "connection_lost" -> R.string.live_voice_error_connection_lost
        "mic_stopped" -> R.string.live_voice_error_mic_stopped
        "mic_unavailable", "audio_unavailable" -> R.string.live_voice_error_mic_unavailable
        "not_connected" -> R.string.live_voice_error_not_connected
        "unavailable" -> R.string.live_voice_error_unavailable
        "revoked" -> R.string.live_voice_error_revoked
        "start_failed", "failed" -> R.string.live_voice_error_start_failed
        "audio_interrupted" -> R.string.live_voice_error_audio_interrupted
        "time_limit" -> R.string.live_voice_ended_time_limit
        "host_stopped", "host" -> R.string.live_voice_ended_host
        else -> null
    }

/**
 * Maps the controller's canonical English failure messages onto localized copy so callers that
 * do not yet provide [AidenLiveVoiceScreenState.statusDetailRes] still localize known endings.
 */
@StringRes
fun aidenLiveVoiceStatusDetailResForMessage(message: String?): Int? =
    when (message?.trim().orEmpty()) {
        "The connection to your computer was lost." -> R.string.live_voice_error_connection_lost
        "The microphone stopped." -> R.string.live_voice_error_mic_stopped
        "The microphone isn't available right now." -> R.string.live_voice_error_mic_unavailable
        "Your computer couldn't start the call." -> R.string.live_voice_error_start_failed
        "This phone can no longer make Live calls to your computer." -> R.string.live_voice_error_revoked
        "The call reached its time limit." -> R.string.live_voice_ended_time_limit
        "Your computer ended the call." -> R.string.live_voice_ended_host
        else -> null
    }

/**
 * Resolves the terminal detail resource: an explicit localized status detail first, then a null
 * resource for a present custom message, then the generic error or ended copy.
 */
@StringRes
fun aidenLiveVoiceTerminalDetailRes(
    phase: AidenLiveVoiceUiPhase,
    statusDetailRes: Int? = null,
    errorMessage: String? = null
): Int? = when {
    statusDetailRes != null -> statusDetailRes
    !errorMessage.isNullOrBlank() -> null
    phase == AidenLiveVoiceUiPhase.ERROR -> R.string.live_voice_error_default
    phase == AidenLiveVoiceUiPhase.ENDED -> R.string.live_voice_ended_default
    else -> null
}

/** The speaker label for a caption line. */
@StringRes
fun aidenLiveVoiceCaptionSpeakerRes(isUser: Boolean): Int =
    if (isUser) R.string.live_voice_speaker_you else R.string.live_voice_speaker_aiden

/** How many caption lines the call screen keeps on view at once (matches iOS `captions.suffix(2)`). */
const val AIDEN_LIVE_VOICE_CAPTION_LIMIT = 2

/** Longest caption text the screen renders before truncating it. */
const val AIDEN_LIVE_VOICE_CAPTION_MAX_CHARACTERS = 800

/**
 * The newest [limit] usable captions, keeping their original order. Blank lines and lines
 * without an id are dropped so the caption card never reserves space for nothing.
 */
fun aidenLiveVoiceVisibleCaptions(
    captions: List<AidenLiveVoiceUiCaption>,
    limit: Int = AIDEN_LIVE_VOICE_CAPTION_LIMIT
): List<AidenLiveVoiceUiCaption> {
    if (limit <= 0) return emptyList()
    val usable = captions.filter { it.id.isNotBlank() && it.text.isNotBlank() }
    return if (usable.size <= limit) usable else usable.takeLast(limit)
}

/**
 * Trims one caption and bounds it to [maxCharacters], appending the localized [ellipsis] when
 * the text is cut. The ellipsis is supplied by the caller so every visible glyph stays in resources.
 */
fun aidenLiveVoiceCaptionText(
    text: String,
    ellipsis: String,
    maxCharacters: Int = AIDEN_LIVE_VOICE_CAPTION_MAX_CHARACTERS
): String {
    if (maxCharacters <= 0) return ""
    val trimmed = text.trim()
    if (trimmed.length <= maxCharacters) return trimmed
    if (ellipsis.length >= maxCharacters) return ellipsis.take(maxCharacters)
    val budget = maxCharacters - ellipsis.length
    return trimmed.take(budget).trimEnd() + ellipsis
}
