package sbtbiswas.AidenOnTheGo.features.livevoice

import android.Manifest
import android.annotation.SuppressLint
import android.content.Context
import android.content.pm.PackageManager
import android.media.AudioAttributes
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
import androidx.core.content.ContextCompat
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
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
import java.util.concurrent.atomic.AtomicLong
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
 * Full-duplex Live call audio: `AudioRecord` on `VOICE_COMMUNICATION` at
 * 16 kHz with echo cancellation and noise suppression when available, and a
 * low-latency `AudioTrack` at 24 kHz for the computer's replies. Audio focus,
 * `MODE_IN_COMMUNICATION` and speaker/Bluetooth routing are held only while
 * the call is open and restored on [stop].
 */
class AndroidAidenLiveVoiceAudioEngine(context: Context) : AidenLiveVoiceAudioIO {
    private val appContext = context.applicationContext
    private val audioManager = appContext.getSystemService(Context.AUDIO_SERVICE) as? AudioManager

    private val _micLevel = MutableStateFlow(0f)
    override val micLevel: StateFlow<Float> = _micLevel.asStateFlow()

    private val _speakerLevel = MutableStateFlow(0f)
    override val speakerLevel: StateFlow<Float> = _speakerLevel.asStateFlow()

    private val lock = Any()
    private val engineGeneration = AtomicLong(0)
    private val playbackGeneration = AtomicLong(0)
    @Volatile private var muted = false
    @Volatile private var speakerphoneOn = true
    @Volatile private var micLevelValue = 0f
    @Volatile private var speakerLevelValue = 0f

    private var engineScope: CoroutineScope? = null
    private var audioRecord: AudioRecord? = null
    private var audioTrack: AudioTrack? = null
    private var echoCanceler: AcousticEchoCanceler? = null
    private var noiseSuppressor: NoiseSuppressor? = null
    private var focusRequest: AudioFocusRequest? = null
    private var previousAudioMode: Int? = null
    private var previousSpeakerphoneOn: Boolean? = null
    private var previousCommunicationDevice: AudioDeviceInfo? = null
    private var bluetoothScoRequested = false
    private val playbackQueue = ConcurrentLinkedQueue<QueuedPcm>()
    private val playbackSignal = Channel<Unit>(Channel.CONFLATED)

    private data class QueuedPcm(val data: ByteArray, val generation: Long)

    override suspend fun start(): Flow<ByteArray> = withContext(Dispatchers.IO) {
        synchronized(lock) {
            stopHardwareLocked()
            if (ContextCompat.checkSelfPermission(appContext, Manifest.permission.RECORD_AUDIO) !=
                PackageManager.PERMISSION_GRANTED
            ) {
                throw AidenLiveVoiceAudioError.PermissionDenied
            }
            val manager = audioManager ?: throw AidenLiveVoiceAudioError.Unavailable
            val generation = engineGeneration.incrementAndGet()
            try {
                val attributes = AudioAttributes.Builder()
                    .setUsage(AudioAttributes.USAGE_VOICE_COMMUNICATION)
                    .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH)
                    .build()
                val focus = AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN_TRANSIENT)
                    .setAudioAttributes(attributes)
                    .setWillPauseWhenDucked(false)
                    .setOnAudioFocusChangeListener { _ -> }
                    .build()
                if (manager.requestAudioFocus(focus) != AudioManager.AUDIOFOCUS_REQUEST_GRANTED) {
                    throw AidenLiveVoiceAudioError.Unavailable
                }
                focusRequest = focus
                previousAudioMode = manager.mode
                manager.mode = AudioManager.MODE_IN_COMMUNICATION
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                    previousCommunicationDevice = manager.communicationDevice
                } else {
                    previousSpeakerphoneOn = legacySpeakerphoneOn(manager)
                }
                applyRouteLocked(manager)
                val recorder = createRecorderLocked()
                val track = createTrackLocked()
                val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
                engineScope = scope
                scope.launch { playbackLoop(track, generation, scope) }
                return@synchronized flow {
                    val buffer = ByteArray(CHUNK_BYTES)
                    var filled = 0
                    while (currentCoroutineContext().isActive && generation == engineGeneration.get()) {
                        val read = try {
                            recorder.read(buffer, filled, buffer.size - filled)
                        } catch (_: SecurityException) {
                            if (generation != engineGeneration.get()) return@flow
                            throw AidenLiveVoiceAudioError.PermissionDenied
                        } catch (_: Exception) {
                            if (generation != engineGeneration.get()) return@flow
                            throw AidenLiveVoiceAudioError.Unavailable
                        }
                        if (generation != engineGeneration.get()) return@flow
                        if (read < 0) throw AidenLiveVoiceAudioError.Unavailable
                        if (read == 0) continue
                        filled += read
                        if (filled >= buffer.size) {
                            val isMuted = muted
                            val target = if (isMuted) 0f else AidenLiveVoiceAudioLevel.levelOfPcm16Le(buffer)
                            if (isMuted) buffer.fill(0)
                            updateMicLevel(target)
                            emit(buffer.copyOf())
                            filled = 0
                        }
                    }
                }.flowOn(Dispatchers.IO)
            } catch (error: AidenLiveVoiceAudioError) {
                stopHardwareLocked()
                throw error
            } catch (_: SecurityException) {
                stopHardwareLocked()
                throw AidenLiveVoiceAudioError.PermissionDenied
            } catch (_: Exception) {
                stopHardwareLocked()
                throw AidenLiveVoiceAudioError.Unavailable
            }
        }
    }

    override fun stop() {
        synchronized(lock) {
            stopHardwareLocked()
        }
    }

    override fun setMuted(muted: Boolean) {
        this.muted = muted
        if (muted) {
            micLevelValue = 0f
            _micLevel.value = 0f
        }
    }

    override fun setSpeakerphone(enabled: Boolean) {
        speakerphoneOn = enabled
        synchronized(lock) {
            if (engineScope != null) runCatching { audioManager?.let(::applyRouteLocked) }
        }
    }

    override fun enqueuePlaybackPcm(pcm: ByteArray) {
        if (pcm.isEmpty() || pcm.size % 2 != 0) return
        synchronized(lock) {
            if (engineScope == null || audioTrack == null) return
            playbackQueue.add(QueuedPcm(pcm.copyOf(), playbackGeneration.get()))
        }
        playbackSignal.trySend(Unit)
    }

    override fun clearPlaybackBuffer() {
        playbackGeneration.incrementAndGet()
        playbackQueue.clear()
        speakerLevelValue = 0f
        _speakerLevel.value = 0f
        val track = synchronized(lock) { audioTrack }
        if (track != null) {
            runCatching {
                track.pause()
                track.flush()
                track.play()
            }
        }
        playbackSignal.trySend(Unit)
    }

    @SuppressLint("MissingPermission")
    private fun createRecorderLocked(): AudioRecord {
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
        audioRecord = recorder
        attachEffects(recorder)
        try {
            recorder.startRecording()
        } catch (error: SecurityException) {
            throw error
        } catch (_: Exception) {
            throw AidenLiveVoiceAudioError.Unavailable
        }
        if (recorder.recordingState != AudioRecord.RECORDSTATE_RECORDING) {
            throw AidenLiveVoiceAudioError.Unavailable
        }
        return recorder
    }

    private fun attachEffects(recorder: AudioRecord) {
        if (AcousticEchoCanceler.isAvailable()) {
            echoCanceler = runCatching { AcousticEchoCanceler.create(recorder.audioSessionId) }.getOrNull()
            echoCanceler?.let { effect -> runCatching { effect.enabled = true } }
        }
        if (NoiseSuppressor.isAvailable()) {
            noiseSuppressor = runCatching { NoiseSuppressor.create(recorder.audioSessionId) }.getOrNull()
            noiseSuppressor?.let { effect -> runCatching { effect.enabled = true } }
        }
    }

    private fun createTrackLocked(): AudioTrack {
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
            track.release()
            throw AidenLiveVoiceAudioError.Unavailable
        }
        audioTrack = track
        runCatching { track.play() }
        if (track.playState != AudioTrack.PLAYSTATE_PLAYING) {
            throw AidenLiveVoiceAudioError.Unavailable
        }
        return track
    }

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
        while (scope.isActive && generation == engineGeneration.get()) {
            val item = playbackQueue.poll()
            if (item == null) {
                updateSpeakerLevel(0f)
                withTimeoutOrNull(CHUNK_MS.toLong()) { playbackSignal.receive() }
                continue
            }
            if (item.generation != playbackGeneration.get()) continue
            if (item.data.isEmpty() || item.data.size % 2 != 0) continue
            updateSpeakerLevel(AidenLiveVoiceAudioLevel.levelOfPcm16Le(item.data))
            var offset = 0
            while (offset < item.data.size && scope.isActive && generation == engineGeneration.get()) {
                if (item.generation != playbackGeneration.get()) break
                val count = minOf(4_096, item.data.size - offset)
                val written = try {
                    track.write(item.data, offset, count)
                } catch (_: Exception) {
                    break
                }
                if (written <= 0) break
                offset += written
            }
        }
    }

    private fun applyRouteLocked(manager: AudioManager) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            val devices = manager.availableCommunicationDevices
            val preferredTypes = if (speakerphoneOn) {
                listOf(AudioDeviceInfo.TYPE_BUILTIN_SPEAKER)
            } else {
                listOf(AudioDeviceInfo.TYPE_BLUETOOTH_SCO, AudioDeviceInfo.TYPE_BUILTIN_EARPIECE)
            }
            val device = preferredTypes.firstNotNullOfOrNull { type -> devices.firstOrNull { it.type == type } }
            if (device != null) {
                manager.setCommunicationDevice(device)
            } else {
                manager.clearCommunicationDevice()
            }
        } else {
            applyLegacyRoute(manager)
        }
    }

    @Suppress("DEPRECATION")
    private fun legacySpeakerphoneOn(manager: AudioManager): Boolean = manager.isSpeakerphoneOn

    @Suppress("DEPRECATION")
    private fun applyLegacyRoute(manager: AudioManager) {
        val bluetoothAvailable = runCatching {
            manager.getDevices(AudioManager.GET_DEVICES_OUTPUTS)
                .any { it.type == AudioDeviceInfo.TYPE_BLUETOOTH_SCO }
        }.getOrDefault(false)
        if (!speakerphoneOn && bluetoothAvailable) {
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

    private fun stopHardwareLocked() {
        engineGeneration.incrementAndGet()
        playbackGeneration.incrementAndGet()
        playbackQueue.clear()
        playbackSignal.trySend(Unit)
        engineScope?.cancel()
        engineScope = null
        echoCanceler?.let { effect -> runCatching { effect.release() } }
        echoCanceler = null
        noiseSuppressor?.let { effect -> runCatching { effect.release() } }
        noiseSuppressor = null
        audioRecord?.let { recorder ->
            runCatching { recorder.stop() }
            runCatching { recorder.release() }
        }
        audioRecord = null
        audioTrack?.let { track ->
            runCatching { track.pause() }
            runCatching { track.flush() }
            runCatching { track.stop() }
            runCatching { track.release() }
        }
        audioTrack = null
        val manager = audioManager
        if (manager != null) {
            focusRequest?.let { focus -> runCatching { manager.abandonAudioFocusRequest(focus) } }
            focusRequest = null
            previousAudioMode?.let { mode -> runCatching { manager.mode = mode } }
            previousAudioMode = null
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                val previous = previousCommunicationDevice
                previousCommunicationDevice = null
                if (previous != null) {
                    runCatching { manager.setCommunicationDevice(previous) }
                } else {
                    runCatching { manager.clearCommunicationDevice() }
                }
            } else {
                restoreLegacyRoute(manager)
            }
        } else {
            bluetoothScoRequested = false
        }
        micLevelValue = 0f
        speakerLevelValue = 0f
        _micLevel.value = 0f
        _speakerLevel.value = 0f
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

    private companion object {
        const val CHUNK_MS = 40
        const val CHUNK_BYTES = AidenLiveVoiceWire.INPUT_SAMPLE_RATE * CHUNK_MS / 1_000 * 2
    }
}
