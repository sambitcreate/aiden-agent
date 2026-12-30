package sbtbiswas.AidenOnTheGo.features.demo

import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.isActive
import okhttp3.HttpUrl.Companion.toHttpUrlOrNull
import sbtbiswas.AidenOnTheGo.features.livevoice.AidenLiveVoiceAudioIO
import sbtbiswas.AidenOnTheGo.features.livevoice.AidenLiveVoiceAudioLevel
import sbtbiswas.AidenOnTheGo.networking.AidenLiveVoiceTransport
import sbtbiswas.AidenOnTheGo.protocol.AidenLiveVoiceEvent
import sbtbiswas.AidenOnTheGo.protocol.AidenLiveVoiceSession
import sbtbiswas.AidenOnTheGo.protocol.AidenLiveVoiceStatus
import sbtbiswas.AidenOnTheGo.protocol.AidenLiveVoiceWire
import java.util.Base64
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicLong
import kotlin.math.PI
import kotlin.math.sin

/**
 * The demo Mac's Live calls (contract revision 72), matching iOS
 * `AidenDemoLiveVoice.swift`. A call opens no microphone and reaches no
 * network: levels, captions and spoken replies are simulated deterministically.
 */
object AidenDemoLiveVoice {
    const val QUESTION = "Why are phones timing out?"
    const val ANSWER = "Discovery can take 8 seconds, so a 10-second limit is too tight. Want me to raise it to 30?"
    const val LONG_ANSWER =
        "Here's what I found. Phones on the office network find your computer through local discovery first, " +
            "and that step alone can take up to 8 seconds when the router is busy. The pairing check then waits for " +
            "the first reply, so with a 10-second limit there's almost no room left, and any slow moment ends the " +
            "attempt. Raising the limit to 30 seconds leaves plenty of margin without making a real failure feel slow, " +
            "because a computer that's switched off still answers within a second or two. I'd also retry discovery " +
            "once before giving up. Want me to raise it to 30?"

    const val DEMO_HOST_SUFFIX = ".aiden.local"
    const val SESSION_ID = AidenDemoIds.LIVE_VOICE_SESSION_ID
    const val MAX_DURATION_SECONDS = 900
    const val CHUNK_MS = 40
    const val MAX_BYTES_PER_POST = 12_800

    val question: String get() = QUESTION
    val answer: String get() = ANSWER
    val longAnswer: String get() = LONG_ANSWER

    fun isDemoEndpoint(endpoint: String): Boolean {
        val host = endpoint.toHttpUrlOrNull()?.host ?: return false
        return host.endsWith(DEMO_HOST_SUFFIX)
    }

    fun transport(
        endsWithTimeLimit: Boolean = false,
        longReply: Boolean = false
    ): AidenDemoLiveVoiceTransport = AidenDemoLiveVoiceTransport(
        endsWithTimeLimit = endsWithTimeLimit,
        longReply = longReply
    )

    fun audio(): AidenDemoLiveVoiceAudio = AidenDemoLiveVoiceAudio()

    /** 24 kHz mono 16-bit little-endian sine audio. */
    fun tone(frames: Int, amplitude: Float): ByteArray {
        val data = ByteArray(frames * 2)
        val rate = AidenLiveVoiceWire.OUTPUT_SAMPLE_RATE.toDouble()
        for (index in 0 until frames) {
            val value = sin(index * 2.0 * PI * 220.0 / rate).toFloat() * amplitude
            val sample = (value.coerceIn(-1f, 1f) * Short.MAX_VALUE).toInt()
            data[index * 2] = (sample and 0xFF).toByte()
            data[index * 2 + 1] = ((sample shr 8) and 0xFF).toByte()
        }
        return data
    }
}

/**
 * A scripted call: ready, the person's question, a spoken reply with its
 * caption, then the call holds until it is hung up (or the time limit, when
 * asked). An interrupt during the spoken reply cuts it off with `interrupted`.
 */
class AidenDemoLiveVoiceTransport(
    private val endsWithTimeLimit: Boolean = false,
    private val longReply: Boolean = false,
    private val startDelayMillis: Long = 300L
) : AidenLiveVoiceTransport {
    private val interrupts = AtomicInteger(0)

    @Volatile
    private var ended = false

    override suspend fun checkAvailability(): AidenLiveVoiceStatus =
        AidenLiveVoiceStatus.Available(
            camera = true,
            maxDurationSeconds = AidenDemoLiveVoice.MAX_DURATION_SECONDS
        )

    override suspend fun startSession(): AidenLiveVoiceSession {
        if (startDelayMillis > 0) delay(startDelayMillis)
        interrupts.set(0)
        ended = false
        return AidenLiveVoiceSession(
            sessionId = AidenDemoLiveVoice.SESSION_ID,
            chunkMs = AidenDemoLiveVoice.CHUNK_MS,
            maxBytesPerPost = AidenDemoLiveVoice.MAX_BYTES_PER_POST,
            camera = true,
            maxDurationSeconds = AidenDemoLiveVoice.MAX_DURATION_SECONDS
        )
    }

    override suspend fun sendAudioChunk(sessionId: String, pcmBytes: ByteArray) {
        requireDemoSession(sessionId)
    }

    override suspend fun sendFrame(sessionId: String, jpeg: ByteArray) {
        requireDemoSession(sessionId)
    }

    override suspend fun sendInterrupt(sessionId: String) {
        requireDemoSession(sessionId)
        interrupts.incrementAndGet()
    }

    override suspend fun endSession(sessionId: String) {
        if (sessionId == AidenDemoLiveVoice.SESSION_ID) ended = true
    }

    override fun openEventStream(sessionId: String): Flow<AidenLiveVoiceEvent> = flow {
        requireDemoSession(sessionId)
        val answer = if (longReply) AidenDemoLiveVoice.LONG_ANSWER else AidenDemoLiveVoice.ANSWER
        val interruptBaseline = interrupts.get()
        emit(AidenLiveVoiceEvent.Ready)
        delay(400)
        emit(
            AidenLiveVoiceEvent.Caption(
                line = 1,
                role = "user",
                text = AidenDemoLiveVoice.QUESTION,
                final = true
            )
        )
        delay(300)
        emit(
            AidenLiveVoiceEvent.Caption(
                line = 2,
                role = "model",
                text = answer,
                final = true
            )
        )
        var interrupted = false
        for (index in 0 until 12) {
            if (interrupts.get() != interruptBaseline) {
                interrupted = true
                break
            }
            val tone = AidenDemoLiveVoice.tone(
                frames = 1_000,
                amplitude = 0.15f + 0.03f * (index % 4)
            )
            emit(AidenLiveVoiceEvent.Audio(Base64.getEncoder().encodeToString(tone)))
            delay(40)
        }
        if (interrupted) {
            emit(AidenLiveVoiceEvent.Interrupted)
        } else {
            emit(AidenLiveVoiceEvent.TurnComplete)
        }
        if (endsWithTimeLimit) {
            delay(400)
            emit(AidenLiveVoiceEvent.Ended(reason = "time_limit", message = null))
            ended = true
            return@flow
        }
        while (currentCoroutineContext().isActive && !ended) {
            delay(100)
        }
    }

    private fun requireDemoSession(sessionId: String) {
        require(sessionId == AidenDemoLiveVoice.SESSION_ID) { "Unknown demo Live session." }
    }
}

/**
 * A simulated microphone that emits silence every 40 ms with an animated
 * level, and a simulated speaker whose level follows queued reply PCM.
 */
class AidenDemoLiveVoiceAudio : AidenLiveVoiceAudioIO {
    private val engineGeneration = AtomicLong(0)
    private val _micLevel = MutableStateFlow(0f)
    override val micLevel: StateFlow<Float> = _micLevel.asStateFlow()
    private val _speakerLevel = MutableStateFlow(0f)
    override val speakerLevel: StateFlow<Float> = _speakerLevel.asStateFlow()

    @Volatile private var muted = false
    @Volatile private var pausedBySystem = false
    @Volatile private var speakerphoneOn = true
    @Volatile private var micLevelValue = 0f
    @Volatile private var speakerLevelValue = 0f
    @Volatile private var speakerTarget = 0f
    @Volatile private var speakerHoldUntilNanos = 0L
    private val silence = ByteArray(AidenLiveVoiceWire.INPUT_SAMPLE_RATE * AidenDemoLiveVoice.CHUNK_MS / 1_000 * 2)

    override suspend fun start(): Flow<ByteArray> {
        val generation = engineGeneration.incrementAndGet()
        muted = false
        pausedBySystem = false
        micLevelValue = 0f
        speakerLevelValue = 0f
        speakerTarget = 0f
        speakerHoldUntilNanos = 0L
        _micLevel.value = 0f
        _speakerLevel.value = 0f
        return flow {
            var tick = 0
            while (currentCoroutineContext().isActive && generation == engineGeneration.get()) {
                val now = System.nanoTime()
                if (speakerHoldUntilNanos != 0L && now >= speakerHoldUntilNanos) {
                    speakerTarget = 0f
                    speakerHoldUntilNanos = 0L
                }
                val micTarget = if (muted || pausedBySystem) 0f else 0.35f + 0.25f * sin(tick.toFloat() / 3f)
                micLevelValue = AidenLiveVoiceAudioLevel.smooth(
                    micLevelValue,
                    micTarget.coerceIn(0f, 1f),
                    AidenDemoLiveVoice.CHUNK_MS.toFloat()
                )
                speakerLevelValue = AidenLiveVoiceAudioLevel.smooth(
                    speakerLevelValue,
                    speakerTarget,
                    AidenDemoLiveVoice.CHUNK_MS.toFloat()
                )
                _micLevel.value = micLevelValue
                _speakerLevel.value = speakerLevelValue
                emit(silence)
                tick++
                delay(AidenDemoLiveVoice.CHUNK_MS.toLong())
            }
        }
    }

    override fun stop() {
        engineGeneration.incrementAndGet()
        muted = false
        pausedBySystem = false
        speakerTarget = 0f
        speakerHoldUntilNanos = 0L
        micLevelValue = 0f
        speakerLevelValue = 0f
        _micLevel.value = 0f
        _speakerLevel.value = 0f
    }

    override fun setMuted(muted: Boolean) {
        this.muted = muted
        if (muted) {
            micLevelValue = 0f
            _micLevel.value = 0f
        }
    }

    override fun setPausedBySystem(paused: Boolean) {
        pausedBySystem = paused
        if (paused) {
            micLevelValue = 0f
            speakerLevelValue = 0f
            speakerTarget = 0f
            speakerHoldUntilNanos = 0L
            _micLevel.value = 0f
            _speakerLevel.value = 0f
        }
    }

    override fun setSpeakerphone(enabled: Boolean) {
        speakerphoneOn = enabled
    }

    override fun enqueuePlaybackPcm(pcm: ByteArray) {
        if (pcm.isEmpty() || pcm.size % 2 != 0) return
        val level = AidenLiveVoiceAudioLevel.levelOfPcm16Le(pcm)
        speakerTarget = level
        val durationMillis = (pcm.size / 2 * 1_000L / AidenLiveVoiceWire.OUTPUT_SAMPLE_RATE).coerceAtLeast(40L)
        speakerHoldUntilNanos = System.nanoTime() + durationMillis * 1_000_000L
    }

    override fun clearPlaybackBuffer() {
        speakerTarget = 0f
        speakerHoldUntilNanos = 0L
        speakerLevelValue = 0f
        _speakerLevel.value = 0f
    }

    /** The last simulated speakerphone toggle; exposed for demo UI state checks. */
    val isSpeakerphoneOn: Boolean get() = speakerphoneOn
}
