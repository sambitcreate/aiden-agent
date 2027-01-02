package sbtbiswas.AidenOnTheGo.features.livevoice

import android.Manifest
import android.annotation.SuppressLint
import android.content.Context
import android.content.pm.PackageManager
import android.media.AudioAttributes
import android.media.AudioDeviceCallback
import android.media.AudioDeviceInfo
import android.media.AudioFocusRequest
import android.media.AudioFormat
import android.media.AudioManager
import android.media.AudioRecord
import android.media.AudioTrack
import android.media.MediaRecorder
import android.media.audiofx.AcousticEchoCanceler
import android.media.audiofx.NoiseSuppressor
import android.os.Build
import android.os.Handler
import android.os.Looper
import androidx.core.content.ContextCompat
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.cancel
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.flow.flowOn
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import sbtbiswas.AidenOnTheGo.protocol.AidenLiveVoiceWire
import java.util.concurrent.ConcurrentLinkedQueue
import java.util.concurrent.CountDownLatch
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong
import java.util.concurrent.atomic.AtomicReference
import kotlin.math.exp
import kotlin.math.log10
import kotlin.math.sqrt

/** A typed reason a Live call's audio could not open. */
sealed class AidenLiveVoiceAudioError(message: String) : Exception(message) {
    /** The person has not granted `RECORD_AUDIO` (or the system withdrew it). */
    object PermissionDenied : AidenLiveVoiceAudioError("Allow microphone access in Settings to talk to Aiden.")

    /** Audio hardware, routing or focus was not available. */
    object Unavailable : AidenLiveVoiceAudioError("The microphone isn't available right now.")
}

/**
 * The microphone and speaker a Live call uses. The Android implementation is
 * [AndroidAidenLiveVoiceAudioEngine]; demo mode and unit tests inject their own.
 */
interface AidenLiveVoiceAudioIO {
    /** Smoothed microphone loudness, 0...1. */
    val micLevel: StateFlow<Float>
    /** Smoothed reply playback loudness, 0...1. */
    val speakerLevel: StateFlow<Float>

    /**
     * Opens the microphone and speaker. Throws [AidenLiveVoiceAudioError.PermissionDenied]
     * when `RECORD_AUDIO` is not granted. The returned flow emits 16 kHz mono
     * 16-bit little-endian PCM in 40 ms chunks.
     */
    suspend fun start(): Flow<ByteArray>

    /** Closes hardware, restores the previous audio state and resets levels. */
    fun stop()

    fun setMuted(muted: Boolean)
    fun setSpeakerphone(enabled: Boolean)

    /** Queues 24 kHz mono 16-bit little-endian PCM to play. */
    fun enqueuePlaybackPcm(pcm: ByteArray)

    /** Drops queued playback immediately, for barge-in or an interrupt. */
    fun clearPlaybackBuffer()

    /**
     * Installs an optional callback invoked when the system permanently takes
     * audio focus away from the call. Engines without focus handling ignore it.
     */
    fun setOnAudioFocusLost(listener: (() -> Unit)?) {}

    /**
     * Installs an optional callback invoked when another call or system session
     * transiently interrupts (`true`) or returns (`false`) audio focus.
     */
    fun setOnAudioFocusPausedChanged(listener: ((Boolean) -> Unit)?) {}

    /** Pauses or resumes microphone capture and playback while another session holds audio focus. */
    fun setPausedBySystem(paused: Boolean) {}
}

/** How a system audio focus change affects a live call. */
internal enum class AidenLiveVoiceFocusAction { NONE, PAUSE, RESUME, END }

/** Pure focus transition mapping shared between the hardware engine and unit tests. */
internal fun aidenLiveVoiceFocusAction(
    focusChange: Int,
    currentlyPaused: Boolean
): AidenLiveVoiceFocusAction = when (focusChange) {
    AudioManager.AUDIOFOCUS_LOSS -> AidenLiveVoiceFocusAction.END
    AudioManager.AUDIOFOCUS_LOSS_TRANSIENT ->
        if (currentlyPaused) AidenLiveVoiceFocusAction.NONE else AidenLiveVoiceFocusAction.PAUSE
    AudioManager.AUDIOFOCUS_GAIN ->
        if (currentlyPaused) AidenLiveVoiceFocusAction.RESUME else AidenLiveVoiceFocusAction.NONE
    else -> AidenLiveVoiceFocusAction.NONE
}

/** PCM16 RMS and smoothing shared by the hardware engine and the demo engine. */
object AidenLiveVoiceAudioLevel {
    const val FLOOR_DECIBELS = -50f
    private const val ATTACK_MS = 45f
    private const val RELEASE_MS = 220f

    fun normalizedFromRms(rms: Float): Float {
        if (!rms.isFinite() || rms <= 0f) return 0f
        val decibels = 20f * log10(rms.toDouble()).toFloat()
        return ((decibels - FLOOR_DECIBELS) / -FLOOR_DECIBELS).coerceIn(0f, 1f)
    }

    fun levelOfPcm16Le(bytes: ByteArray, offset: Int = 0, length: Int = bytes.size - offset): Float {
        if (offset < 0 || length < 2 || offset >= bytes.size) return 0f
        val available = minOf(length, bytes.size - offset)
        val samples = available / 2
        if (samples <= 0) return 0f
        var sum = 0.0
        for (index in 0 until samples) {
            val at = offset + index * 2
            val low = bytes[at].toInt() and 0xFF
            val high = bytes[at + 1].toInt()
            val sample = ((high shl 8) or low).toShort().toDouble() / 32_768.0
            sum += sample * sample
        }
        if (!sum.isFinite()) return 0f
        return normalizedFromRms(sqrt(sum / samples).toFloat())
    }

    fun smooth(current: Float, target: Float, elapsedMs: Float = 40f): Float {
        val safeCurrent = if (current.isFinite()) current.coerceIn(0f, 1f) else 0f
        val safeTarget = if (target.isFinite()) target.coerceIn(0f, 1f) else 0f
        if (elapsedMs <= 0f) return safeCurrent
        val tau = if (safeTarget > safeCurrent) ATTACK_MS else RELEASE_MS
        val alpha = 1f - exp((-elapsedMs / tau).toDouble()).toFloat()
        return (safeCurrent + (safeTarget - safeCurrent) * alpha).coerceIn(0f, 1f)
    }
}

/**
 * FIFO of reply PCM chunks capped by total bytes. A hostile or fast host cannot grow
 * the playback queue without bound: the oldest chunks are evicted on overflow.
 */
internal class AidenLiveVoicePlaybackQueue(private val maxBytes: Int) {
    data class QueuedPcm(val data: ByteArray, val generation: Long)

    private val items = ConcurrentLinkedQueue<QueuedPcm>()
    private val queuedPlaybackBytes = AtomicLong(0L)

    val totalBytes: Long
        get() = queuedPlaybackBytes.get()

    fun enqueue(pcm: ByteArray, generation: Long) {
        if (pcm.isEmpty() || pcm.size % 2 != 0) return
        val copy = pcm.copyOf()
        queuedPlaybackBytes.addAndGet(copy.size.toLong())
        items.add(QueuedPcm(copy, generation))
        while (queuedPlaybackBytes.get() > maxBytes.toLong()) {
            val evicted = items.poll() ?: break
            queuedPlaybackBytes.addAndGet(-evicted.data.size.toLong())
        }
    }

    fun poll(): QueuedPcm? {
        val item = items.poll() ?: return null
        queuedPlaybackBytes.addAndGet(-item.data.size.toLong())
        return item
    }

    fun clear() {
        while (true) {
            val removed = items.poll() ?: break
            queuedPlaybackBytes.addAndGet(-removed.data.size.toLong())
        }
    }
}

/**
 * Atomic generation-fenced lifecycle state for [AndroidAidenLiveVoiceAudioEngine].
 * Ensures a superseded `start()` can never clear the `active` flag of a newer call.
 */
internal class AidenLiveVoiceEngineLifecycle {
    private data class State(val generation: Long, val active: Boolean)

    private val state = AtomicReference(State(generation = 0L, active = false))

    val generation: Long
        get() = state.get().generation

    val isActive: Boolean
        get() = state.get().active

    fun beginStart(): Long {
        while (true) {
            val current = state.get()
            val next = State(generation = current.generation + 1L, active = true)
            if (state.compareAndSet(current, next)) return next.generation
        }
    }

    fun stop(): Long {
        while (true) {
            val current = state.get()
            val next = State(generation = current.generation + 1L, active = false)
            if (state.compareAndSet(current, next)) return next.generation
        }
    }

    /** Clears `active` only when [expectedGeneration] is still the latest generation. */
    fun deactivateIfCurrent(expectedGeneration: Long): Boolean {
        while (true) {
            val current = state.get()
            if (current.generation != expectedGeneration) return false
            if (!current.active) return true
            val next = State(generation = current.generation, active = false)
            if (state.compareAndSet(current, next)) return true
        }
    }

    fun isCurrent(expectedGeneration: Long): Boolean {
        val current = state.get()
        return current.active && current.generation == expectedGeneration
    }
}

/**
 * Pure headset detection shared between the hardware engine and JVM unit tests.
 * Recognizes wired headsets/headphones, USB headsets, Bluetooth SCO/A2DP, and
 * (on API 31+) BLE headsets.
 */
internal fun aidenHasConnectedHeadset(
    deviceTypes: Iterable<Int>,
    bleHeadsetType: Int? = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
        AudioDeviceInfo.TYPE_BLE_HEADSET
    } else {
        null
    }
): Boolean = deviceTypes.any { type ->
    type == AudioDeviceInfo.TYPE_WIRED_HEADSET ||
        type == AudioDeviceInfo.TYPE_WIRED_HEADPHONES ||
        type == AudioDeviceInfo.TYPE_USB_HEADSET ||
        type == AudioDeviceInfo.TYPE_BLUETOOTH_SCO ||
        type == AudioDeviceInfo.TYPE_BLUETOOTH_A2DP ||
        (bleHeadsetType != null && type == bleHeadsetType)
}

/**
 * Tracks speakerphone vs headset routing for one active call. When a headset is
 * already connected at call start, speakerphone defaults to `false` (and the
 * controller's immediate post-start default `setSpeakerphone(true)` sync does
 * not override the headset). Plugging or unplugging a headset mid-call re-routes
 * dynamically.
 */
internal class AidenLiveVoiceAudioRouteState {
    @Volatile
    var speakerphoneOn: Boolean = true
        private set

    private var suppressInitialSpeakerTrue: Boolean = false
    private var restoreSpeakerOnHeadsetDisconnect: Boolean = false

    fun onCallStart(headsetConnected: Boolean) {
        speakerphoneOn = !headsetConnected
        suppressInitialSpeakerTrue = headsetConnected
        restoreSpeakerOnHeadsetDisconnect = false
    }

    /** Returns true when the audio route should be re-applied. */
    fun onSetSpeakerphone(enabled: Boolean, headsetConnected: Boolean): Boolean {
        if (suppressInitialSpeakerTrue && enabled && headsetConnected) {
            suppressInitialSpeakerTrue = false
            return false
        }
        suppressInitialSpeakerTrue = false
        restoreSpeakerOnHeadsetDisconnect = false
        speakerphoneOn = enabled
        return true
    }

    /** Returns true so the newly connected headset becomes the active route. */
    fun onHeadsetConnected(): Boolean {
        suppressInitialSpeakerTrue = false
        if (speakerphoneOn) {
            restoreSpeakerOnHeadsetDisconnect = true
            speakerphoneOn = false
        }
        return true
    }

    /** Returns true so audio re-routes cleanly away from the removed headset. */
    fun onHeadsetDisconnected(headsetStillConnected: Boolean): Boolean {
        suppressInitialSpeakerTrue = false
        if (!headsetStillConnected && restoreSpeakerOnHeadsetDisconnect) {
            restoreSpeakerOnHeadsetDisconnect = false
            speakerphoneOn = true
        }
        return true
    }

    fun reset() {
        speakerphoneOn = true
        suppressInitialSpeakerTrue = false
        restoreSpeakerOnHeadsetDisconnect = false
    }
}

/**
 * Full-duplex Live call audio: `AudioRecord` on `VOICE_COMMUNICATION` at
 * 16 kHz with echo cancellation and noise suppression when available, and a
 * low-latency `AudioTrack` at 24 kHz for the computer's replies. Audio focus,
 * `MODE_IN_COMMUNICATION` and speaker/headset routing are held only while
 * the call is open and restored on [stop].
 */
class AndroidAidenLiveVoiceAudioEngine(context: Context) : AidenLiveVoiceAudioIO {
    private val appContext = context.applicationContext
    private val audioManager = appContext.getSystemService(Context.AUDIO_SERVICE) as? AudioManager

    private val _micLevel = MutableStateFlow(0f)
    override val micLevel: StateFlow<Float> = _micLevel.asStateFlow()

    private val _speakerLevel = MutableStateFlow(0f)
    override val speakerLevel: StateFlow<Float> = _speakerLevel.asStateFlow()

    private val lifecycle = AidenLiveVoiceEngineLifecycle()
    private val playbackGeneration = AtomicLong(0)
    private val trackLock = Any()
    @Volatile private var muted = false
    @Volatile private var pausedBySystem = false
    @Volatile private var micLevelValue = 0f
    @Volatile private var speakerLevelValue = 0f
    @Volatile private var onAudioFocusLost: (() -> Unit)? = null
    @Volatile private var onAudioFocusPausedChanged: ((Boolean) -> Unit)? = null

    @Volatile private var runtime: AudioRuntime? = null
    @Volatile private var activeRecorder: AudioRecord? = null
    @Volatile private var activeTrack: AudioTrack? = null

    // Hardware lifecycle, focus and route state are touched only on the serial audio executor.
    private val routeState = AidenLiveVoiceAudioRouteState()
    private var focusRequest: AudioFocusRequest? = null
    private var previousAudioMode: Int? = null
    private var previousSpeakerphoneOn: Boolean? = null
    private var audioDeviceCallback: AudioDeviceCallback? = null
    private var bluetoothScoRequested = false
    private var routeApplied = false

    private val playbackQueue = AidenLiveVoicePlaybackQueue(MAX_PLAYBACK_QUEUE_BYTES)
    private val playbackSignal = Channel<Unit>(Channel.CONFLATED)

    override suspend fun start(): Flow<ByteArray> {
        val generation = lifecycle.beginStart()
        pausedBySystem = false
        return withContext(AUDIO_DISPATCHER) {
            if (!isCurrent(generation)) {
                lifecycle.deactivateIfCurrent(generation)
                throw CancellationException("Live voice audio was stopped.")
            }
            teardownOnExecutor()
            if (!isCurrent(generation)) {
                lifecycle.deactivateIfCurrent(generation)
                throw CancellationException("Live voice audio was stopped.")
            }
            var pendingRecorder: AudioRecord? = null
            var pendingEcho: AcousticEchoCanceler? = null
            var pendingNoise: NoiseSuppressor? = null
            var pendingCapture: CaptureHandle? = null
            var pendingTrack: AudioTrack? = null
            var pendingScope: CoroutineScope? = null
            var runtimeRegistered = false
            try {
                if (ContextCompat.checkSelfPermission(appContext, Manifest.permission.RECORD_AUDIO) !=
                    PackageManager.PERMISSION_GRANTED
                ) {
                    throw AidenLiveVoiceAudioError.PermissionDenied
                }
                val manager = audioManager ?: throw AidenLiveVoiceAudioError.Unavailable
                val attributes = AudioAttributes.Builder()
                    .setUsage(AudioAttributes.USAGE_VOICE_COMMUNICATION)
                    .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH)
                    .build()
                val focus = AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN_TRANSIENT)
                    .setAudioAttributes(attributes)
                    .setWillPauseWhenDucked(false)
                    .setOnAudioFocusChangeListener { change -> onFocusChanged(generation, change) }
                    .build()
                if (manager.requestAudioFocus(focus) != AudioManager.AUDIOFOCUS_REQUEST_GRANTED) {
                    throw AidenLiveVoiceAudioError.Unavailable
                }
                focusRequest = focus
                previousAudioMode = manager.mode
                runCatching { manager.mode = AudioManager.MODE_IN_COMMUNICATION }
                if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S) {
                    previousSpeakerphoneOn = legacySpeakerphoneOn(manager)
                }
                routeState.onCallStart(hasConnectedHeadset(manager))
                routeApplied = true
                registerAudioDeviceCallbackOnExecutor(manager, generation)
                applyRouteOnExecutor(manager)
                ensureCurrent(generation)

                val recorder = createRecorder()
                pendingRecorder = recorder
                val echoCanceler = createEchoCanceler(recorder)
                pendingEcho = echoCanceler
                val noiseSuppressor = createNoiseSuppressor(recorder)
                pendingNoise = noiseSuppressor
                ensureCurrent(generation)

                val track = createTrack()
                pendingTrack = track
                ensureCurrent(generation)

                val capture = CaptureHandle(recorder, echoCanceler, noiseSuppressor)
                pendingCapture = capture
                val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
                pendingScope = scope
                val newRuntime = AudioRuntime(generation, capture, track, scope)
                activeRecorder = recorder
                activeTrack = track
                runtime = newRuntime
                runtimeRegistered = true
                scope.launch { playbackLoop(track, generation, scope) }
                ensureCurrent(generation)
                captureFlow(capture, generation)
            } catch (error: CancellationException) {
                lifecycle.deactivateIfCurrent(generation)
                if (!runtimeRegistered) cleanupPendingStart(pendingScope, pendingCapture, pendingRecorder, pendingEcho, pendingNoise, pendingTrack)
                teardownOnExecutor()
                throw error
            } catch (error: AidenLiveVoiceAudioError) {
                lifecycle.deactivateIfCurrent(generation)
                if (!runtimeRegistered) cleanupPendingStart(pendingScope, pendingCapture, pendingRecorder, pendingEcho, pendingNoise, pendingTrack)
                teardownOnExecutor()
                throw error
            } catch (_: SecurityException) {
                lifecycle.deactivateIfCurrent(generation)
                if (!runtimeRegistered) cleanupPendingStart(pendingScope, pendingCapture, pendingRecorder, pendingEcho, pendingNoise, pendingTrack)
                teardownOnExecutor()
                throw AidenLiveVoiceAudioError.PermissionDenied
            } catch (_: Exception) {
                lifecycle.deactivateIfCurrent(generation)
                if (!runtimeRegistered) cleanupPendingStart(pendingScope, pendingCapture, pendingRecorder, pendingEcho, pendingNoise, pendingTrack)
                teardownOnExecutor()
                throw AidenLiveVoiceAudioError.Unavailable
            }
        }
    }

    /**
     * Stops the call without blocking the caller (including the Main thread on dispose):
     * flips the active/generation flags, unblocks the capture read, and queues the
     * hardware release and audio-state restoration on the serial audio executor.
     */
    override fun stop() {
        lifecycle.stop()
        pausedBySystem = false
        playbackGeneration.incrementAndGet()
        playbackQueue.clear()
        playbackSignal.trySend(Unit)
        micLevelValue = 0f
        speakerLevelValue = 0f
        _micLevel.value = 0f
        _speakerLevel.value = 0f
        runtime?.let { current ->
            current.capture.requestStop()
            current.scope.cancel()
        }
        AUDIO_EXECUTOR.execute { teardownOnExecutor() }
    }

    override fun setMuted(muted: Boolean) {
        this.muted = muted
        if (muted) {
            micLevelValue = 0f
            _micLevel.value = 0f
        }
    }

    override fun setSpeakerphone(enabled: Boolean) {
        AUDIO_EXECUTOR.execute {
            val manager = audioManager
            val headsetConnected = manager != null && hasConnectedHeadset(manager)
            if (!routeState.onSetSpeakerphone(enabled, headsetConnected)) return@execute
            if (!lifecycle.isActive || !routeApplied || manager == null) return@execute
            runCatching { applyRouteOnExecutor(manager) }
        }
    }

    override fun setOnAudioFocusLost(listener: (() -> Unit)?) {
        onAudioFocusLost = listener
    }

    override fun setOnAudioFocusPausedChanged(listener: ((Boolean) -> Unit)?) {
        onAudioFocusPausedChanged = listener
    }

    override fun setPausedBySystem(paused: Boolean) {
        pausedBySystem = paused
        if (paused) {
            playbackGeneration.incrementAndGet()
            playbackQueue.clear()
            micLevelValue = 0f
            speakerLevelValue = 0f
            _micLevel.value = 0f
            _speakerLevel.value = 0f
            playbackSignal.trySend(Unit)
            val track = activeTrack ?: return
            AUDIO_EXECUTOR.execute {
                synchronized(trackLock) {
                    if (activeTrack === track) {
                        runCatching {
                            track.pause()
                            track.flush()
                        }
                    }
                }
            }
        } else {
            val track = activeTrack ?: return
            AUDIO_EXECUTOR.execute {
                synchronized(trackLock) {
                    if (activeTrack === track && lifecycle.isActive && !pausedBySystem) {
                        runCatching { track.play() }
                    }
                }
            }
        }
    }

    override fun enqueuePlaybackPcm(pcm: ByteArray) {
        if (pcm.isEmpty() || pcm.size % 2 != 0) return
        if (pausedBySystem) return
        val current = runtime ?: return
        if (!lifecycle.isCurrent(current.generation)) return
        playbackQueue.enqueue(pcm, playbackGeneration.get())
        playbackSignal.trySend(Unit)
    }

    override fun clearPlaybackBuffer() {
        playbackGeneration.incrementAndGet()
        playbackQueue.clear()
        speakerLevelValue = 0f
        _speakerLevel.value = 0f
        playbackSignal.trySend(Unit)
        val track = activeTrack ?: return
        AUDIO_EXECUTOR.execute {
            synchronized(trackLock) {
                if (activeTrack === track) {
                    runCatching {
                        track.pause()
                        track.flush()
                        track.play()
                    }
                }
            }
        }
    }

    @SuppressLint("MissingPermission")
    private fun createRecorder(): AudioRecord {
        val minimum = AudioRecord.getMinBufferSize(
            AidenLiveVoiceWire.INPUT_SAMPLE_RATE,
            AudioFormat.CHANNEL_IN_MONO,
            AudioFormat.ENCODING_PCM_16BIT
        )
        if (minimum <= 0) throw AidenLiveVoiceAudioError.Unavailable
        val recorder = AudioRecord.Builder()
            .setAudioSource(MediaRecorder.AudioSource.VOICE_COMMUNICATION)
            .setAudioFormat(
                AudioFormat.Builder()
                    .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                    .setSampleRate(AidenLiveVoiceWire.INPUT_SAMPLE_RATE)
                    .setChannelMask(AudioFormat.CHANNEL_IN_MONO)
                    .build()
            )
            .setBufferSizeInBytes(maxOf(minimum, CHUNK_BYTES * 4))
            .build()
        if (recorder.state != AudioRecord.STATE_INITIALIZED) {
            recorder.release()
            throw AidenLiveVoiceAudioError.Unavailable
        }
        try {
            recorder.startRecording()
        } catch (error: SecurityException) {
            recorder.release()
            throw error
        } catch (_: Exception) {
            recorder.release()
            throw AidenLiveVoiceAudioError.Unavailable
        }
        if (recorder.recordingState != AudioRecord.RECORDSTATE_RECORDING) {
            recorder.release()
            throw AidenLiveVoiceAudioError.Unavailable
        }
        return recorder
    }

    private fun createEchoCanceler(recorder: AudioRecord): AcousticEchoCanceler? {
        if (!AcousticEchoCanceler.isAvailable()) return null
        val effect = runCatching { AcousticEchoCanceler.create(recorder.audioSessionId) }.getOrNull()
            ?: return null
        runCatching { effect.enabled = true }
        return effect
    }

    private fun createNoiseSuppressor(recorder: AudioRecord): NoiseSuppressor? {
        if (!NoiseSuppressor.isAvailable()) return null
        val effect = runCatching { NoiseSuppressor.create(recorder.audioSessionId) }.getOrNull()
            ?: return null
        runCatching { effect.enabled = true }
        return effect
    }

    private fun createTrack(): AudioTrack {
        val minimum = AudioTrack.getMinBufferSize(
            AidenLiveVoiceWire.OUTPUT_SAMPLE_RATE,
            AudioFormat.CHANNEL_OUT_MONO,
            AudioFormat.ENCODING_PCM_16BIT
        )
        if (minimum <= 0) throw AidenLiveVoiceAudioError.Unavailable
        val track = AudioTrack.Builder()
            .setAudioAttributes(
                AudioAttributes.Builder()
                    .setUsage(AudioAttributes.USAGE_VOICE_COMMUNICATION)
                    .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH)
                    .build()
            )
            .setAudioFormat(
                AudioFormat.Builder()
                    .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                    .setSampleRate(AidenLiveVoiceWire.OUTPUT_SAMPLE_RATE)
                    .setChannelMask(AudioFormat.CHANNEL_OUT_MONO)
                    .build()
            )
            .setBufferSizeInBytes(maxOf(minimum, 8_192))
            .setTransferMode(AudioTrack.MODE_STREAM)
            .setPerformanceMode(AudioTrack.PERFORMANCE_MODE_LOW_LATENCY)
            .build()
        if (track.state != AudioTrack.STATE_INITIALIZED) {
            synchronized(trackLock) { runCatching { track.release() } }
            throw AidenLiveVoiceAudioError.Unavailable
        }
        synchronized(trackLock) { runCatching { track.play() } }
        if (track.playState != AudioTrack.PLAYSTATE_PLAYING) {
            synchronized(trackLock) { runCatching { track.release() } }
            throw AidenLiveVoiceAudioError.Unavailable
        }
        return track
    }

    private fun captureFlow(capture: CaptureHandle, generation: Long): Flow<ByteArray> = flow {
        capture.started.set(true)
        try {
            val buffer = ByteArray(CHUNK_BYTES)
            var filled = 0
            while (currentCoroutineContext().isActive && isCurrent(generation)) {
                val read = try {
                    capture.recorder.read(buffer, filled, buffer.size - filled)
                } catch (_: SecurityException) {
                    if (!isCurrent(generation)) return@flow
                    throw AidenLiveVoiceAudioError.PermissionDenied
                } catch (_: Exception) {
                    if (!isCurrent(generation)) return@flow
                    throw AidenLiveVoiceAudioError.Unavailable
                }
                if (!isCurrent(generation)) return@flow
                if (read < 0) throw AidenLiveVoiceAudioError.Unavailable
                if (read == 0) continue
                filled += read
                if (filled >= buffer.size) {
                    val suppressed = muted || pausedBySystem
                    val target = if (suppressed) 0f else AidenLiveVoiceAudioLevel.levelOfPcm16Le(buffer)
                    if (suppressed) buffer.fill(0)
                    updateMicLevel(target)
                    emit(buffer.copyOf())
                    filled = 0
                }
            }
        } finally {
            capture.releaseOnce()
            capture.exited.countDown()
        }
    }.flowOn(Dispatchers.IO)

    private fun updateMicLevel(target: Float) {
        val next = AidenLiveVoiceAudioLevel.smooth(micLevelValue, target, CHUNK_MS.toFloat())
        micLevelValue = next
        if (_micLevel.value != next) _micLevel.value = next
    }

    private fun updateSpeakerLevel(target: Float) {
        val next = AidenLiveVoiceAudioLevel.smooth(speakerLevelValue, target, CHUNK_MS.toFloat())
        speakerLevelValue = next
        if (_speakerLevel.value != next) _speakerLevel.value = next
    }

    private suspend fun playbackLoop(track: AudioTrack, generation: Long, scope: CoroutineScope) {
        while (scope.isActive && isCurrent(generation)) {
            val item = playbackQueue.poll()
            if (item == null) {
                updateSpeakerLevel(0f)
                withTimeoutOrNull(CHUNK_MS.toLong()) { playbackSignal.receive() }
                continue
            }
            if (item.generation != playbackGeneration.get()) continue
            if (pausedBySystem) {
                updateSpeakerLevel(0f)
                continue
            }
            if (item.data.isEmpty() || item.data.size % 2 != 0) continue
            updateSpeakerLevel(AidenLiveVoiceAudioLevel.levelOfPcm16Le(item.data))
            var offset = 0
            while (offset < item.data.size && scope.isActive && isCurrent(generation)) {
                val count = minOf(4_096, item.data.size - offset)
                val written = synchronized(trackLock) {
                    if (item.generation != playbackGeneration.get() || !isCurrent(generation)) {
                        -1
                    } else {
                        try {
                            track.write(item.data, offset, count)
                        } catch (_: Exception) {
                            0
                        }
                    }
                }
                if (written <= 0) break
                offset += written
            }
        }
    }

    private fun onFocusChanged(generation: Long, focusChange: Int) {
        if (!isCurrent(generation)) return
        when (aidenLiveVoiceFocusAction(focusChange, pausedBySystem)) {
            AidenLiveVoiceFocusAction.END -> {
                clearPlaybackBuffer()
                onAudioFocusLost?.invoke()
            }
            AidenLiveVoiceFocusAction.PAUSE -> {
                setPausedBySystem(true)
                onAudioFocusPausedChanged?.invoke(true)
            }
            AidenLiveVoiceFocusAction.RESUME -> {
                setPausedBySystem(false)
                onAudioFocusPausedChanged?.invoke(false)
            }
            AidenLiveVoiceFocusAction.NONE -> Unit
        }
    }

    private fun hasConnectedHeadset(manager: AudioManager): Boolean {
        val outputTypes = runCatching {
            manager.getDevices(AudioManager.GET_DEVICES_OUTPUTS).map { it.type }
        }.getOrDefault(emptyList())
        if (aidenHasConnectedHeadset(outputTypes)) return true
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            val communicationTypes = runCatching {
                manager.availableCommunicationDevices.map { it.type }
            }.getOrDefault(emptyList())
            if (aidenHasConnectedHeadset(communicationTypes)) return true
        }
        return false
    }

    private fun registerAudioDeviceCallbackOnExecutor(manager: AudioManager, generation: Long) {
        audioDeviceCallback?.let { existing ->
            runCatching { manager.unregisterAudioDeviceCallback(existing) }
            audioDeviceCallback = null
        }
        val callback = object : AudioDeviceCallback() {
            override fun onAudioDevicesAdded(addedDevices: Array<out AudioDeviceInfo>) {
                if (!aidenHasConnectedHeadset(addedDevices.map { it.type })) return
                AUDIO_EXECUTOR.execute {
                    if (!isCurrent(generation) || !routeApplied) return@execute
                    val currentManager = audioManager ?: return@execute
                    if (routeState.onHeadsetConnected()) {
                        runCatching { applyRouteOnExecutor(currentManager) }
                    }
                }
            }

            override fun onAudioDevicesRemoved(removedDevices: Array<out AudioDeviceInfo>) {
                if (!aidenHasConnectedHeadset(removedDevices.map { it.type })) return
                AUDIO_EXECUTOR.execute {
                    if (!isCurrent(generation) || !routeApplied) return@execute
                    val currentManager = audioManager ?: return@execute
                    val stillConnected = hasConnectedHeadset(currentManager)
                    if (routeState.onHeadsetDisconnected(stillConnected)) {
                        runCatching { applyRouteOnExecutor(currentManager) }
                    }
                }
            }
        }
        runCatching {
            manager.registerAudioDeviceCallback(callback, Handler(Looper.getMainLooper()))
            audioDeviceCallback = callback
        }
    }

    private fun applyRouteOnExecutor(manager: AudioManager) {
        val speakerphoneOn = routeState.speakerphoneOn
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            val devices = manager.availableCommunicationDevices
            val preferredTypes = if (speakerphoneOn) {
                listOf(AudioDeviceInfo.TYPE_BUILTIN_SPEAKER)
            } else {
                listOf(
                    AudioDeviceInfo.TYPE_BLE_HEADSET,
                    AudioDeviceInfo.TYPE_USB_HEADSET,
                    AudioDeviceInfo.TYPE_WIRED_HEADSET,
                    AudioDeviceInfo.TYPE_WIRED_HEADPHONES,
                    AudioDeviceInfo.TYPE_BLUETOOTH_SCO,
                    AudioDeviceInfo.TYPE_BUILTIN_EARPIECE
                )
            }
            val device = preferredTypes.firstNotNullOfOrNull { type -> devices.firstOrNull { it.type == type } }
            if (device != null) {
                manager.setCommunicationDevice(device)
            } else {
                manager.clearCommunicationDevice()
            }
        } else {
            applyLegacyRoute(manager, speakerphoneOn)
        }
    }

    @Suppress("DEPRECATION")
    private fun legacySpeakerphoneOn(manager: AudioManager): Boolean = manager.isSpeakerphoneOn

    @Suppress("DEPRECATION")
    private fun applyLegacyRoute(manager: AudioManager, speakerphoneOn: Boolean) {
        val outputs = runCatching {
            manager.getDevices(AudioManager.GET_DEVICES_OUTPUTS)
        }.getOrDefault(emptyArray())
        val wiredOrUsbConnected = outputs.any {
            it.type == AudioDeviceInfo.TYPE_WIRED_HEADSET ||
                it.type == AudioDeviceInfo.TYPE_WIRED_HEADPHONES ||
                it.type == AudioDeviceInfo.TYPE_USB_HEADSET
        }
        val bluetoothAvailable = outputs.any { it.type == AudioDeviceInfo.TYPE_BLUETOOTH_SCO }
        if (!speakerphoneOn && !wiredOrUsbConnected && bluetoothAvailable) {
            if (!bluetoothScoRequested) {
                runCatching { manager.startBluetoothSco() }
                bluetoothScoRequested = true
            }
            runCatching { manager.isBluetoothScoOn = true }
            runCatching { manager.isSpeakerphoneOn = false }
        } else {
            if (bluetoothScoRequested) {
                runCatching { manager.stopBluetoothSco() }
                bluetoothScoRequested = false
            }
            runCatching { manager.isBluetoothScoOn = false }
            runCatching { manager.isSpeakerphoneOn = speakerphoneOn }
        }
    }

    private fun isCurrent(generation: Long): Boolean =
        lifecycle.isCurrent(generation)

    private fun ensureCurrent(generation: Long) {
        if (!isCurrent(generation)) throw CancellationException("Live voice audio was stopped.")
    }

    private fun cleanupPendingStart(
        scope: CoroutineScope?,
        capture: CaptureHandle?,
        recorder: AudioRecord?,
        echoCanceler: AcousticEchoCanceler?,
        noiseSuppressor: NoiseSuppressor?,
        track: AudioTrack?
    ) {
        scope?.cancel()
        val pendingCapture = capture ?: recorder?.let { CaptureHandle(it, echoCanceler, noiseSuppressor) }
        pendingCapture?.releaseOnce()
        track?.let { audioTrack ->
            synchronized(trackLock) {
                runCatching { audioTrack.pause() }
                runCatching { audioTrack.flush() }
                runCatching { audioTrack.stop() }
                runCatching { audioTrack.release() }
            }
        }
    }

    private fun teardownOnExecutor() {
        val current = runtime
        runtime = null
        activeRecorder = null
        activeTrack = null
        if (current != null) {
            current.scope.cancel()
            current.capture.requestStop()
            val track = current.track
            synchronized(trackLock) {
                if (activeTrack === track) activeTrack = null
                runCatching { track.pause() }
                runCatching { track.flush() }
                runCatching { track.stop() }
                runCatching { track.release() }
            }
            val capture = current.capture
            if (!capture.started.get()) {
                capture.releaseOnce()
            } else if (capture.exited.await(CAPTURE_EXIT_TIMEOUT_MS, TimeUnit.MILLISECONDS)) {
                capture.releaseOnce()
            }
        }
        playbackGeneration.incrementAndGet()
        playbackQueue.clear()
        playbackSignal.trySend(Unit)
        restoreAudioStateOnExecutor()
        micLevelValue = 0f
        speakerLevelValue = 0f
        _micLevel.value = 0f
        _speakerLevel.value = 0f
    }

    private fun restoreAudioStateOnExecutor() {
        val manager = audioManager
        if (manager != null) {
            audioDeviceCallback?.let { callback ->
                runCatching { manager.unregisterAudioDeviceCallback(callback) }
            }
            focusRequest?.let { focus -> runCatching { manager.abandonAudioFocusRequest(focus) } }
            previousAudioMode?.let { mode -> runCatching { manager.mode = mode } }
            if (routeApplied) {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                    runCatching { manager.clearCommunicationDevice() }
                } else {
                    restoreLegacyRoute(manager)
                }
            }
        }
        audioDeviceCallback = null
        focusRequest = null
        previousAudioMode = null
        previousSpeakerphoneOn = null
        bluetoothScoRequested = false
        routeApplied = false
        routeState.reset()
    }

    @Suppress("DEPRECATION")
    private fun restoreLegacyRoute(manager: AudioManager) {
        if (bluetoothScoRequested) {
            runCatching { manager.stopBluetoothSco() }
            bluetoothScoRequested = false
        }
        runCatching { manager.isBluetoothScoOn = false }
        val previousSpeaker = previousSpeakerphoneOn
        previousSpeakerphoneOn = null
        if (previousSpeaker != null) {
            runCatching { manager.isSpeakerphoneOn = previousSpeaker }
        }
    }

    private class CaptureHandle(
        val recorder: AudioRecord,
        val echoCanceler: AcousticEchoCanceler?,
        val noiseSuppressor: NoiseSuppressor?
    ) {
        val started = AtomicBoolean(false)
        val exited = CountDownLatch(1)
        private val stopRequested = AtomicBoolean(false)
        private val released = AtomicBoolean(false)

        fun requestStop() {
            if (stopRequested.compareAndSet(false, true)) {
                runCatching { recorder.stop() }
            }
        }

        fun releaseOnce() {
            if (!released.compareAndSet(false, true)) return
            requestStop()
            echoCanceler?.let { effect -> runCatching { effect.release() } }
            noiseSuppressor?.let { effect -> runCatching { effect.release() } }
            runCatching { recorder.release() }
        }
    }

    private class AudioRuntime(
        val generation: Long,
        val capture: CaptureHandle,
        val track: AudioTrack,
        val scope: CoroutineScope
    )

    companion object {
        /** ~4.3 minutes (12 MiB) of 24 kHz mono PCM16 audio so unpaced host replies aren't dropped while staying bounded. */
        const val MAX_PLAYBACK_QUEUE_BYTES = 12 * 1024 * 1024
        private const val CHUNK_MS = 40
        private const val CHUNK_BYTES = AidenLiveVoiceWire.INPUT_SAMPLE_RATE * CHUNK_MS / 1_000 * 2
        private const val CAPTURE_EXIT_TIMEOUT_MS = 1_000L
        private val AUDIO_EXECUTOR: ExecutorService = Executors.newSingleThreadExecutor { runnable ->
            Thread(runnable, "aiden-live-voice-audio").apply { isDaemon = true }
        }
        private val AUDIO_DISPATCHER: CoroutineDispatcher = AUDIO_EXECUTOR.asCoroutineDispatcher()
    }
}
