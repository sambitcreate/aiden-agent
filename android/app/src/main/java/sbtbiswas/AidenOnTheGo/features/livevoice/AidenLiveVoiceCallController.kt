package sbtbiswas.AidenOnTheGo.features.livevoice

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.collect
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import sbtbiswas.AidenOnTheGo.networking.AidenLiveVoiceTransport
import sbtbiswas.AidenOnTheGo.protocol.AidenLiveVoiceEvent
import sbtbiswas.AidenOnTheGo.protocol.AidenLiveVoiceSession
import sbtbiswas.AidenOnTheGo.protocol.AidenLiveVoiceWire
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteClientException
import java.time.Instant
import java.util.Base64
import java.util.concurrent.atomic.AtomicLong
import kotlin.math.min

enum class AidenLiveVoicePhase {
    IDLE,
    CONNECTING,
    LISTENING,
    THINKING,
    SPEAKING,

    /** Reserved for a transport that can resume without ending the call; revision 72 ends a lost call. */
    RECONNECTING,
    ENDED,
    ERROR;

    val isLive: Boolean
        get() = this == CONNECTING ||
            this == LISTENING ||
            this == THINKING ||
            this == SPEAKING ||
            this == RECONNECTING
}

enum class AidenLiveVoiceSpeaker { USER, ASSISTANT }

data class AidenLiveVoiceCaption(
    val id: Int,
    val speaker: AidenLiveVoiceSpeaker,
    val text: String,
    val isFinal: Boolean,
    val timestamp: Instant
)

data class AidenLiveVoiceCallState(
    val phase: AidenLiveVoicePhase = AidenLiveVoicePhase.IDLE,
    val sessionId: String? = null,
    val targetTitle: String = "Aiden",
    val machineName: String = "",
    val isMuted: Boolean = false,
    val isSpeakerphoneOn: Boolean = true,
    val isPushToTalk: Boolean = false,
    val micLevel: Float = 0f,
    val speakerLevel: Float = 0f,
    val captions: List<AidenLiveVoiceCaption> = emptyList(),
    val elapsedSeconds: Int = 0,
    val errorMessage: String? = null,
    val canRetry: Boolean = false,
    val endedReason: String? = null
)

/**
 * One Live call from tap to hang-up, ported from `AidenLiveVoiceCallModel.swift`.
 * Every async result is fenced by the call generation it belongs to, so a reply
 * that lands after the call ended or restarted is dropped.
 */
class AidenLiveVoiceCallController(
    private val transport: AidenLiveVoiceTransport,
    private val audio: AidenLiveVoiceAudioIO,
    scope: CoroutineScope? = null,
    private val keepAliveIntervalMillis: Long = DEFAULT_KEEP_ALIVE_INTERVAL_MILLIS
) {
    private val ownsScope = scope == null
    private val scope: CoroutineScope = scope ?: CoroutineScope(SupervisorJob() + Dispatchers.Default)

    private val _state = MutableStateFlow(AidenLiveVoiceCallState())
    val state: StateFlow<AidenLiveVoiceCallState> = _state.asStateFlow()

    private val lock = Any()
    private val sendLock = Any()
    private val generation = AtomicLong(0)
    private val jobs = mutableListOf<Job>()

    @Volatile private var activeSession: AidenLiveVoiceSession? = null
    @Volatile private var isReady = false
    @Volatile private var isSending = false
    @Volatile private var queuedSinceCheck = false
    @Volatile private var pushToTalkActive = false
    @Volatile private var closed = false
    private var pending = ByteArray(0)

    /**
     * Starts a call. Only a tap reaches here; nothing starts a call in the
     * background. The controller asks for no microphone permission itself: the
     * caller requests `RECORD_AUDIO` first, and a refusal surfaces as
     * [AidenLiveVoiceAudioError.PermissionDenied] from [AndroidAidenLiveVoiceAudioEngine].
     */
    fun startCall(machineName: String = "", targetTitle: String = "Aiden") {
        if (closed || _state.value.phase.isLive) return
        val gen = generation.incrementAndGet()
        synchronized(lock) {
            jobs.toList().forEach { it.cancel() }
            jobs.clear()
            activeSession = null
            isReady = false
            isSending = false
            queuedSinceCheck = false
            pushToTalkActive = false
        }
        synchronized(sendLock) { pending = ByteArray(0) }
        val keepPushToTalk = _state.value.isPushToTalk
        _state.value = AidenLiveVoiceCallState(
            phase = AidenLiveVoicePhase.CONNECTING,
            targetTitle = targetTitle,
            machineName = machineName,
            isMuted = false,
            isSpeakerphoneOn = true,
            isPushToTalk = keepPushToTalk
        )
        trackJob(scope.launch { open(gen) }, gen)
        trackJob(scope.launch { runTimer(gen) }, gen)
        trackJob(scope.launch { runKeepAlive(gen) }, gen)
    }

    /** The person hung up. */
    fun endCall() {
        if (!_state.value.phase.isLive) return
        finish(
            gen = generation.get(),
            phase = AidenLiveVoicePhase.ENDED,
            message = null,
            endedReason = "user",
            hangUp = true
        )
    }

    fun toggleMute() {
        if (!_state.value.phase.isLive) return
        val muted = !_state.value.isMuted
        audio.setMuted(muted)
        _state.update { it.copy(isMuted = muted, micLevel = if (muted) 0f else it.micLevel) }
    }

    fun toggleSpeakerphone() {
        if (!_state.value.phase.isLive) return
        val enabled = !_state.value.isSpeakerphoneOn
        audio.setSpeakerphone(enabled)
        _state.update { it.copy(isSpeakerphoneOn = enabled) }
    }

    fun setPushToTalk(enabled: Boolean) {
        if (!enabled) pushToTalkActive = false
        _state.update { current ->
            current.copy(
                isPushToTalk = enabled,
                micLevel = if (!enabled || pushToTalkActive) current.micLevel else 0f
            )
        }
    }

    fun beginPushToTalk() {
        if (!_state.value.isPushToTalk || !_state.value.phase.isLive) return
        pushToTalkActive = true
    }

    fun endPushToTalk() {
        pushToTalkActive = false
        _state.update { current ->
            if (current.isPushToTalk && !current.isMuted) current.copy(micLevel = 0f) else current
        }
    }

    /** Clears queued playback at once and asks the call to stop the current reply. */
    fun interrupt() {
        if (!_state.value.phase.isLive) return
        val gen = generation.get()
        audio.clearPlaybackBuffer()
        _state.update { current ->
            if (!current.phase.isLive) current else current.copy(
                phase = if (current.phase == AidenLiveVoicePhase.SPEAKING ||
                    current.phase == AidenLiveVoicePhase.THINKING
                ) {
                    AidenLiveVoicePhase.LISTENING
                } else {
                    current.phase
                },
                speakerLevel = 0f
            )
        }
        val sessionId = activeSession?.sessionId ?: _state.value.sessionId ?: return
        trackJob(scope.launch {
            try {
                transport.sendInterrupt(sessionId)
            } catch (error: CancellationException) {
                throw error
            } catch (_: Exception) {
                // An interrupt that does not reach the computer is harmless:
                // local playback is already cleared.
            }
        }, gen)
    }

    /** Sends one camera still when the call's session allows the camera. */
    fun sendFrame(jpeg: ByteArray) {
        if (!_state.value.phase.isLive) return
        val session = activeSession ?: return
        if (!session.camera || jpeg.isEmpty() || jpeg.size > MAX_FRAME_BYTES) return
        val gen = generation.get()
        trackJob(scope.launch {
            try {
                transport.sendFrame(session.sessionId, jpeg)
            } catch (error: CancellationException) {
                throw error
            } catch (_: Exception) {
                // A still that does not arrive is only missed; the call carries on.
            }
        }, gen)
    }

    /** Stops the call (hanging up the session if one is open) and releases the controller. */
    fun close() {
        if (_state.value.phase.isLive) {
            endCall()
        } else {
            val jobsToCancel: List<Job>
            synchronized(lock) {
                generation.incrementAndGet()
                jobsToCancel = jobs.toList()
                jobs.clear()
                activeSession = null
                isReady = false
                synchronized(sendLock) {
                    isSending = false
                    pending = ByteArray(0)
                }
                queuedSinceCheck = false
                pushToTalkActive = false
            }
            jobsToCancel.forEach { it.cancel() }
            audio.stop()
            _state.update { it.copy(micLevel = 0f, speakerLevel = 0f) }
        }
        closed = true
        if (ownsScope) scope.cancel()
    }

    private suspend fun open(gen: Long) {
        val inputFlow: Flow<ByteArray>
        try {
            inputFlow = audio.start()
        } catch (error: CancellationException) {
            if (generation.get() == gen) audio.stop()
            throw error
        } catch (error: Exception) {
            if (generation.get() == gen) {
                finish(
                    gen = gen,
                    phase = AidenLiveVoicePhase.ERROR,
                    message = messageForAudioError(error),
                    endedReason = null,
                    hangUp = false
                )
            } else if (!_state.value.phase.isLive) {
                audio.stop()
            }
            return
        }
        if (generation.get() != gen) {
            if (!_state.value.phase.isLive) audio.stop()
            return
        }
        audio.setMuted(false)
        audio.setSpeakerphone(_state.value.isSpeakerphoneOn)
        val session: AidenLiveVoiceSession
        try {
            session = transport.startSession()
        } catch (error: CancellationException) {
            if (generation.get() == gen) audio.stop()
            throw error
        } catch (error: Exception) {
            if (generation.get() == gen) {
                finish(
                    gen = gen,
                    phase = AidenLiveVoicePhase.ERROR,
                    message = messageForStartError(error),
                    endedReason = null,
                    hangUp = false
                )
            } else if (!_state.value.phase.isLive) {
                audio.stop()
            }
            return
        }
        if (generation.get() != gen) {
            // The call ended while the computer was starting it: hang up the
            // session it made so nothing stays open on the computer.
            launchHangUp(session.sessionId)
            return
        }
        activeSession = session
        _state.update { it.copy(sessionId = session.sessionId) }

        trackJob(scope.launch {
            audio.micLevel.collect { level ->
                if (generation.get() != gen) return@collect
                val transmitting = isTransmitting()
                _state.update { current ->
                    if (!current.phase.isLive) current
                    else current.copy(micLevel = if (transmitting) level else 0f)
                }
            }
        }, gen)
        trackJob(scope.launch {
            audio.speakerLevel.collect { level ->
                if (generation.get() != gen) return@collect
                _state.update { current ->
                    if (!current.phase.isLive) current else current.copy(speakerLevel = level)
                }
            }
        }, gen)
        trackJob(scope.launch { collectInput(inputFlow, gen) }, gen)
        trackJob(scope.launch { readEvents(session, gen) }, gen)
    }

    private suspend fun collectInput(inputFlow: Flow<ByteArray>, gen: Long) {
        try {
            inputFlow.collect { chunk ->
                if (generation.get() != gen) return@collect
                val transmitting = isTransmitting()
                val outgoing = if (transmitting) chunk else ByteArray(chunk.size)
                val level = if (transmitting) audio.micLevel.value else 0f
                _state.update { current ->
                    if (!current.phase.isLive) current
                    else current.copy(micLevel = if (transmitting) level else 0f)
                }
                enqueue(outgoing, gen)
            }
        } catch (error: CancellationException) {
            throw error
        } catch (error: Exception) {
            if (generation.get() == gen) {
                finish(
                    gen = gen,
                    phase = AidenLiveVoicePhase.ERROR,
                    message = messageForAudioError(error),
                    endedReason = null,
                    hangUp = true
                )
            }
            return
        }
        if (generation.get() == gen) {
            finish(
                gen = gen,
                phase = AidenLiveVoicePhase.ERROR,
                message = MICROPHONE_STOPPED_MESSAGE,
                endedReason = null,
                hangUp = true
            )
        }
    }

    private suspend fun readEvents(session: AidenLiveVoiceSession, gen: Long) {
        try {
            transport.openEventStream(session.sessionId).collect { event ->
                if (generation.get() != gen) return@collect
                handleEvent(gen, event)
            }
        } catch (error: CancellationException) {
            throw error
        } catch (_: Exception) {
            if (generation.get() == gen) {
                finish(
                    gen = gen,
                    phase = AidenLiveVoicePhase.ERROR,
                    message = CONNECTION_LOST_MESSAGE,
                    endedReason = null,
                    hangUp = true
                )
            }
            return
        }
        if (generation.get() == gen) {
            finish(
                gen = gen,
                phase = AidenLiveVoicePhase.ERROR,
                message = CONNECTION_LOST_MESSAGE,
                endedReason = null,
                hangUp = true
            )
        }
    }

    private fun handleEvent(gen: Long, event: AidenLiveVoiceEvent) {
        if (generation.get() != gen) return
        when (event) {
            AidenLiveVoiceEvent.Ready -> {
                isReady = true
                _state.update { current ->
                    if (current.phase == AidenLiveVoicePhase.CONNECTING) {
                        current.copy(phase = AidenLiveVoicePhase.LISTENING)
                    } else {
                        current
                    }
                }
                pumpSender(gen)
            }
            is AidenLiveVoiceEvent.Audio -> {
                val pcm = try {
                    Base64.getDecoder().decode(event.data)
                } catch (_: IllegalArgumentException) {
                    ByteArray(0)
                }
                if (pcm.isNotEmpty() && pcm.size % 2 == 0) {
                    audio.enqueuePlaybackPcm(pcm)
                    _state.update { current ->
                        if (!current.phase.isLive) current
                        else current.copy(phase = AidenLiveVoicePhase.SPEAKING)
                    }
                }
            }
            is AidenLiveVoiceEvent.Caption -> {
                val speaker = if (event.role == "user") {
                    AidenLiveVoiceSpeaker.USER
                } else {
                    AidenLiveVoiceSpeaker.ASSISTANT
                }
                val caption = AidenLiveVoiceCaption(
                    id = event.line,
                    speaker = speaker,
                    text = event.text,
                    isFinal = event.final,
                    timestamp = Instant.now()
                )
                _state.update { current ->
                    if (!current.phase.isLive) return@update current
                    val existing = current.captions.indexOfFirst { it.id == caption.id }
                    val captions = if (existing >= 0) {
                        current.captions.toMutableList().also { it[existing] = caption }
                    } else {
                        val appended = (current.captions + caption).sortedBy { it.id }
                        if (appended.size > CAPTION_LIMIT) appended.takeLast(CAPTION_LIMIT) else appended
                    }
                    val phase = if (speaker == AidenLiveVoiceSpeaker.USER &&
                        event.final &&
                        current.phase == AidenLiveVoicePhase.LISTENING
                    ) {
                        AidenLiveVoicePhase.THINKING
                    } else {
                        current.phase
                    }
                    current.copy(captions = captions, phase = phase)
                }
            }
            AidenLiveVoiceEvent.Interrupted -> {
                audio.clearPlaybackBuffer()
                _state.update { current ->
                    if (!current.phase.isLive) current
                    else current.copy(phase = AidenLiveVoicePhase.LISTENING, speakerLevel = 0f)
                }
            }
            AidenLiveVoiceEvent.TurnComplete -> {
                _state.update { current ->
                    if (!current.phase.isLive) current
                    else current.copy(phase = AidenLiveVoicePhase.LISTENING)
                }
            }
            is AidenLiveVoiceEvent.Ended -> {
                val message = event.message ?: messageForEndReason(event.reason)
                finish(
                    gen = gen,
                    phase = AidenLiveVoicePhase.ENDED,
                    message = message,
                    endedReason = event.reason,
                    hangUp = false
                )
            }
        }
    }

    private fun enqueue(pcm: ByteArray, gen: Long) {
        synchronized(sendLock) {
            if (generation.get() != gen || closed) return
            queuedSinceCheck = true
            pending += pcm
            val limit = if (isReady) PENDING_LIMIT else PRE_READY_LIMIT
            if (pending.size > limit) {
                pending = pending.copyOfRange(pending.size - limit, pending.size)
            }
        }
        pumpSender(gen)
    }

    private fun pumpSender(gen: Long) {
        val sessionId: String
        val body: ByteArray
        synchronized(sendLock) {
            if (generation.get() != gen || closed || !isReady || isSending) return
            val session = activeSession ?: return
            val chunkBytes = liveVoiceChunkBytes(session)
            if (chunkBytes <= 0) return
            val threshold = min(chunkBytes * CHUNKS_PER_POST, session.maxBytesPerPost)
            if (pending.size < threshold) return
            val size = min((pending.size / chunkBytes) * chunkBytes, session.maxBytesPerPost)
            if (size <= 0) return
            body = pending.copyOfRange(0, size)
            pending = pending.copyOfRange(size, pending.size)
            isSending = true
            sessionId = session.sessionId
        }
        val job = scope.launch {
            var gone = false
            try {
                transport.sendAudioChunk(sessionId, body)
            } catch (error: CancellationException) {
                throw error
            } catch (error: AidenRemoteClientException.Server) {
                if (error.statusCode == 410 || error.statusCode == 404) gone = true
            } catch (_: Exception) {
                // A dropped post loses a moment of audio; the call carries on.
            }
            if (generation.get() != gen) return@launch
            synchronized(sendLock) { isSending = false }
            if (gone) {
                finish(
                    gen = gen,
                    phase = AidenLiveVoicePhase.ERROR,
                    message = CONNECTION_LOST_MESSAGE,
                    endedReason = null,
                    hangUp = false
                )
            } else {
                pumpSender(gen)
            }
        }
        trackJob(job, gen)
    }

    private fun keepAlive(gen: Long) {
        if (generation.get() != gen) return
        val current = _state.value
        val held = current.isMuted || (current.isPushToTalk && !pushToTalkActive)
        val send = held && !queuedSinceCheck
        queuedSinceCheck = false
        if (!send) return
        val session = activeSession ?: return
        val chunkBytes = liveVoiceChunkBytes(session)
        if (chunkBytes <= 0) return
        synchronized(sendLock) {
            if (generation.get() != gen || closed) return
            pending += ByteArray(chunkBytes * CHUNKS_PER_POST)
            val limit = if (isReady) PENDING_LIMIT else PRE_READY_LIMIT
            if (pending.size > limit) pending = pending.copyOfRange(pending.size - limit, pending.size)
        }
        pumpSender(gen)
    }

    private suspend fun runTimer(gen: Long) {
        while (currentCoroutineContext().isActive && generation.get() == gen) {
            delay(1_000)
            if (generation.get() != gen) return
            _state.update { current ->
                if (current.phase.isLive) current.copy(elapsedSeconds = current.elapsedSeconds + 1) else current
            }
        }
    }

    private suspend fun runKeepAlive(gen: Long) {
        while (currentCoroutineContext().isActive && generation.get() == gen) {
            delay(keepAliveIntervalMillis.coerceAtLeast(1))
            if (generation.get() != gen) return
            keepAlive(gen)
        }
    }

    private fun finish(
        gen: Long,
        phase: AidenLiveVoicePhase,
        message: String?,
        endedReason: String?,
        hangUp: Boolean
    ) {
        val sessionId: String?
        val jobsToCancel: List<Job>
        synchronized(lock) {
            if (generation.get() != gen) return
            generation.incrementAndGet()
            sessionId = activeSession?.sessionId ?: _state.value.sessionId
            activeSession = null
            isReady = false
            synchronized(sendLock) {
                isSending = false
                pending = ByteArray(0)
            }
            queuedSinceCheck = false
            pushToTalkActive = false
            jobsToCancel = jobs.toList()
            jobs.clear()
        }
        jobsToCancel.forEach { it.cancel() }
        audio.stop()
        _state.update { current ->
            current.copy(
                phase = phase,
                micLevel = 0f,
                speakerLevel = 0f,
                errorMessage = message,
                endedReason = endedReason,
                canRetry = true
            )
        }
        if (hangUp && sessionId != null) launchHangUp(sessionId)
    }

    private fun trackJob(job: Job, gen: Long) {
        synchronized(lock) {
            if (generation.get() == gen && !closed) {
                jobs.add(job)
                job.invokeOnCompletion {
                    synchronized(lock) { jobs.remove(job) }
                }
            } else {
                job.cancel()
            }
        }
    }

    private fun launchHangUp(sessionId: String) {
        CoroutineScope(SupervisorJob() + Dispatchers.IO).launch {
            try {
                transport.endSession(sessionId)
            } catch (_: CancellationException) {
                // Best-effort hang-up was cancelled; the host ends an idle call itself.
            } catch (_: Exception) {
                // Best-effort hang-up; the host ends an idle call itself.
            }
        }
    }

    private fun isTransmitting(): Boolean {
        val current = _state.value
        if (current.isMuted) return false
        if (current.isPushToTalk && !pushToTalkActive) return false
        return true
    }

    private fun liveVoiceChunkBytes(session: AidenLiveVoiceSession): Int =
        session.chunkMs * AidenLiveVoiceWire.INPUT_SAMPLE_RATE / 1_000 * 2

    companion object {
        const val CAPTION_LIMIT = 4
        const val PENDING_LIMIT = 64_000
        const val PRE_READY_LIMIT = 6_400
        const val CHUNKS_PER_POST = 4
        const val DEFAULT_KEEP_ALIVE_INTERVAL_MILLIS = 15_000L
        const val MAX_FRAME_BYTES = 1_000_000
        const val MAX_MESSAGE_LENGTH = 240
        private const val CONNECTION_LOST_MESSAGE = "The connection to your computer was lost."
        private const val MICROPHONE_STOPPED_MESSAGE = "The microphone stopped."
        private const val START_FAILED_MESSAGE = "Your computer couldn't start the call."
        private const val PERMISSION_MESSAGE = "Allow microphone access in Settings to talk to Aiden."
        private const val AUDIO_UNAVAILABLE_MESSAGE = "The microphone isn't available right now."

        fun messageForEndReason(reason: String): String = when (reason) {
            "user" -> "The call ended."
            "replaced" -> "A newer Live call took over from this one."
            "time_limit" -> "The call reached its time limit."
            "idle" -> "The call ended after a quiet stretch."
            "revoked" -> "This phone can no longer make Live calls to your computer."
            "host_stopped" -> "Your computer ended the call."
            "failed" -> "The Live call stopped unexpectedly."
            else -> "The call ended."
        }

        fun messageForAudioError(error: Throwable): String = when (error) {
            AidenLiveVoiceAudioError.PermissionDenied -> PERMISSION_MESSAGE
            else -> AUDIO_UNAVAILABLE_MESSAGE
        }

        fun messageForStartError(error: Throwable): String {
            val server = error as? AidenRemoteClientException.Server
            val message = server?.body?.message.orEmpty()
            return if (message.isNotEmpty()) {
                message.take(MAX_MESSAGE_LENGTH)
            } else {
                START_FAILED_MESSAGE
            }
        }
    }
}
