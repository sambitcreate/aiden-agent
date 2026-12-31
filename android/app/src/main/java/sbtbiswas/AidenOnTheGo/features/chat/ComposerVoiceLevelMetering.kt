package sbtbiswas.AidenOnTheGo.features.chat

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.Composable
import androidx.compose.runtime.State
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import java.lang.ref.WeakReference
import kotlin.math.exp
import kotlin.math.log10
import kotlin.math.max
import kotlin.math.sqrt
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import sbtbiswas.AidenOnTheGo.ui.theme.AidenMotion
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion

/**
 * The microphone's loudness as the level meter draws it: 0 for silence, 1 for a shout.
 * Ported from iOS `ComposerVoiceLevel`: RMS is mapped on a decibel scale from
 * [FLOOR_DECIBELS] to full scale, which follows speech better than raw amplitude.
 */
object ComposerVoiceLevel {
    /** Quieter than this reads as silence. */
    const val FLOOR_DECIBELS: Float = -50f

    /** Android's SpeechRecognizer reports `onRmsChanged` on a 0..10 dB scale. */
    const val RECOGNIZER_FLOOR_DB: Float = 0f
    const val RECOGNIZER_CEILING_DB: Float = 10f

    private const val FULL_SCALE_SAMPLE = 32_768.0

    /** RMS of the first [count] finite samples in [samples]; non-finite samples never peg the meter. */
    fun rms(samples: FloatArray, count: Int = samples.size): Float {
        if (samples.isEmpty() || count <= 0) return 0f
        val total = minOf(count, samples.size)
        var sum = 0f
        for (index in 0 until total) {
            val sample = samples[index]
            if (sample.isFinite()) sum += sample * sample
        }
        if (!sum.isFinite()) return 0f
        return sqrt(sum / total.toFloat())
    }

    /** [rms] on a decibel scale from [FLOOR_DECIBELS] (0) to full scale (1). */
    fun normalized(rms: Float): Float {
        if (!rms.isFinite() || rms <= 0f) return 0f
        val decibels = 20f * log10(rms.toDouble()).toFloat()
        return ((decibels - FLOOR_DECIBELS) / -FLOOR_DECIBELS).coerceIn(0f, 1f)
    }

    /** Converts Android `SpeechRecognizer.onRmsChanged(rmsdB)` into the 0..1 meter scale. */
    fun normalizedFromRecognizerRms(rmsdB: Float): Float {
        if (!rmsdB.isFinite()) return 0f
        val span = RECOGNIZER_CEILING_DB - RECOGNIZER_FLOOR_DB
        return ((rmsdB - RECOGNIZER_FLOOR_DB) / span).coerceIn(0f, 1f)
    }

    /** [normalized] level for signed 16-bit PCM samples. */
    fun levelOfPcm16(
        samples: ShortArray,
        offset: Int = 0,
        count: Int = samples.size - offset
    ): Float {
        if (offset < 0 || count <= 0 || offset >= samples.size) return 0f
        val length = minOf(count, samples.size - offset)
        if (length <= 0) return 0f
        var sum = 0.0
        for (index in offset until offset + length) {
            val value = samples[index].toDouble() / FULL_SCALE_SAMPLE
            sum += value * value
        }
        return normalized(sqrt(sum / length).toFloat())
    }

    /** [normalized] level for little-endian signed 16-bit PCM bytes (AudioRecord output). */
    fun levelOfPcm16Le(bytes: ByteArray, length: Int = bytes.size, offset: Int = 0): Float {
        if (offset < 0 || length <= 0 || offset >= bytes.size) return 0f
        val byteCount = minOf(length, bytes.size - offset)
        val sampleCount = byteCount / 2
        if (sampleCount <= 0) return 0f
        var sum = 0.0
        for (index in 0 until sampleCount) {
            val at = offset + index * 2
            val low = bytes[at].toInt() and 0xFF
            val high = bytes[at + 1].toInt()
            val sample = ((high shl 8) or low).toShort()
            val value = sample.toDouble() / FULL_SCALE_SAMPLE
            sum += value * value
        }
        return normalized(sqrt(sum / sampleCount).toFloat())
    }
}

/** The recent levels the meter shows, oldest first. */
object ComposerVoiceLevelHistory {
    const val capacity = 12

    fun appending(level: Float, to: List<Float>): List<Float> {
        if (capacity <= 0) return emptyList()
        val start = (to.size + 1 - capacity).coerceAtLeast(0)
        val result = ArrayList<Float>(minOf(capacity, to.size + 1))
        for (index in start until to.size) result.add(to[index])
        result.add(level)
        return result
    }
}

/** The smoothed level and rolling bar history the composer draws. */
data class AidenVoiceMeterSnapshot(
    val level: Float = 0f,
    val levels: List<Float> = emptyList()
)

/**
 * Converts raw microphone samples (Android `onRmsChanged` dB or PCM RMS) into a smoothly
 * attacked/released normalized level and rolling bar history. A noise floor clamps quiet
 * input to silence, and [tick] decays the meter during pauses so a recording that stops
 * sending callbacks does not leave the bars pinned high.
 *
 * All mutations are safe from the main thread (SpeechRecognizer callbacks) and the PCM
 * reader thread; the [snapshot] StateFlow is observable from Compose.
 */
class ComposerVoiceMeter(
    private val attackMs: Float = DEFAULT_ATTACK_MS,
    private val releaseMs: Float = DEFAULT_RELEASE_MS,
    private val idleTimeoutMs: Long = DEFAULT_IDLE_TIMEOUT_MS,
    private val idleDecayMs: Float = DEFAULT_IDLE_DECAY_MS,
    private val noiseFloor: Float = DEFAULT_NOISE_FLOOR,
    private val historyCapacity: Int = ComposerVoiceLevelHistory.capacity
) {
    private val lock = Any()
    private val _snapshot = MutableStateFlow(AidenVoiceMeterSnapshot())
    val snapshot: StateFlow<AidenVoiceMeterSnapshot> = _snapshot.asStateFlow()

    private var level = 0f
    private var history: List<Float> = emptyList()
    private var lastSampleMs: Long? = null
    private var lastDecayTickMs: Long? = null

    fun onSpeechRecognizerRms(rmsdB: Float, nowMs: Long = nowMs()) {
        onLevel(ComposerVoiceLevel.normalizedFromRecognizerRms(rmsdB), nowMs)
    }

    fun onPcm16(
        samples: ShortArray,
        offset: Int = 0,
        count: Int = samples.size - offset,
        nowMs: Long = nowMs()
    ) {
        onLevel(ComposerVoiceLevel.levelOfPcm16(samples, offset, count), nowMs)
    }

    fun onPcm16Le(
        bytes: ByteArray,
        length: Int = bytes.size,
        offset: Int = 0,
        nowMs: Long = nowMs()
    ) {
        onLevel(ComposerVoiceLevel.levelOfPcm16Le(bytes, length, offset), nowMs)
    }

    /** Feeds one normalized 0..1 level into the attack/release filter. */
    fun onLevel(rawLevel: Float, nowMs: Long = nowMs()) {
        synchronized(lock) {
            val previousSample = lastSampleMs
            val elapsedSincePrevious = previousSample?.let { (nowMs - it).coerceAtLeast(0L) }
            val stepMs = when (elapsedSincePrevious) {
                null -> DEFAULT_STEP_MS
                else -> elapsedSincePrevious.coerceAtMost(MAX_STEP_MS).toFloat()
            }
            var next = level
            if (elapsedSincePrevious != null && elapsedSincePrevious > idleTimeoutMs) {
                val idleMs = (elapsedSincePrevious - idleTimeoutMs).coerceAtMost(MAX_IDLE_MS).toFloat()
                next += (0f - next) * alphaFor(idleMs, idleDecayMs)
            }
            val target = if (rawLevel.isFinite()) {
                val clamped = rawLevel.coerceIn(0f, 1f)
                if (clamped < noiseFloor) 0f else clamped
            } else {
                0f
            }
            val tau = if (target > next) attackMs else releaseMs
            next += (target - next) * alphaFor(stepMs, tau)
            if (!next.isFinite()) next = 0f
            if (next < SNAP_TO_ZERO) next = 0f
            next = next.coerceIn(0f, 1f)
            level = next
            history = appendHistory(history, next)
            lastSampleMs = nowMs
            lastDecayTickMs = nowMs
            publishLocked()
        }
    }

    /**
     * Decays the meter toward silence when no samples arrive for [idleTimeoutMs].
     * Call from the recording ticker so pauses fall back smoothly.
     */
    fun tick(nowMs: Long = nowMs()) {
        synchronized(lock) {
            val sampled = lastSampleMs ?: return
            if (nowMs - sampled < idleTimeoutMs) return
            if (level <= 0f && history.isEmpty()) return
            val prior = lastDecayTickMs ?: sampled
            val dt = (nowMs - prior).coerceIn(0L, MAX_DECAY_STEP_MS).toFloat()
            if (dt <= 0f) return
            var next = level
            next += (0f - next) * alphaFor(dt, idleDecayMs)
            if (next < SNAP_TO_ZERO) next = 0f
            level = next.coerceIn(0f, 1f)
            lastDecayTickMs = nowMs
            history = if (level <= 0f) emptyList() else appendHistory(history, level)
            publishLocked()
        }
    }

    /** Clears the meter when a recording ends or is discarded. */
    fun reset() {
        synchronized(lock) {
            level = 0f
            history = emptyList()
            lastSampleMs = null
            lastDecayTickMs = null
            publishLocked()
        }
    }

    private fun appendHistory(current: List<Float>, next: Float): List<Float> {
        if (historyCapacity <= 0) return emptyList()
        val result = ArrayList<Float>(historyCapacity)
        val keep = minOf(current.size, historyCapacity - 1)
        for (index in (current.size - keep) until current.size) result.add(current[index])
        result.add(next)
        return result
    }

    private fun publishLocked() {
        val next = AidenVoiceMeterSnapshot(level = level, levels = history)
        if (_snapshot.value != next) _snapshot.value = next
    }

    private fun alphaFor(dtMs: Float, tauMs: Float): Float =
        if (dtMs <= 0f || tauMs <= 0f) 0f else 1f - exp(-dtMs / tauMs)

    companion object {
        const val DEFAULT_ATTACK_MS = 45f
        const val DEFAULT_RELEASE_MS = 220f
        const val DEFAULT_IDLE_TIMEOUT_MS = 700L
        const val DEFAULT_IDLE_DECAY_MS = 220f
        const val DEFAULT_NOISE_FLOOR = 0.04f
        const val DEFAULT_STEP_MS = 50f
        const val MAX_STEP_MS = 250L
        const val MAX_IDLE_MS = 2_000L
        const val MAX_DECAY_STEP_MS = 250L
        const val SNAP_TO_ZERO = 0.005f

        fun nowMs(): Long = System.nanoTime() / 1_000_000L
    }
}

/** Pure bar geometry for [AidenAudioLevelMeter], matching iOS `AidenAudioLevelMeter`. */
object AidenAudioLevelMeterModel {
    /** The smallest bar, as a share of the full height, so a silent meter still reads listening. */
    const val FLOOR: Float = 0.15f

    fun barHeights(levels: List<Float>, count: Int, floor: Float = FLOOR): List<Float> {
        if (count <= 0) return emptyList()
        val recent = if (levels.size > count) levels.subList(levels.size - count, levels.size) else levels
        val result = ArrayList<Float>(count)
        repeat(count - recent.size) { result.add(floor) }
        for (level in recent) {
            val value = if (level.isFinite()) level.coerceIn(0f, 1f) else floor
            result.add(max(floor, value))
        }
        return result
    }

    /** One steady shape for reduced motion: the average level, in a fixed arch. */
    fun stillHeights(levels: List<Float>, count: Int, floor: Float = FLOOR): List<Float> {
        val live = barHeights(levels, count, floor)
        if (live.isEmpty()) return emptyList()
        val mean = live.sum() / live.size.toFloat()
        val middle = (count - 1) / 2f
        return List(count) { index ->
            val distance = if (middle == 0f) 0f else kotlin.math.abs(index - middle) / middle
            max(floor, mean * (1f - 0.4f * distance))
        }
    }
}

/**
 * A few rounded bars that rise with the microphone's live level while the person speaks.
 * One Canvas draws every bar and only reads its animated targets inside DrawScope, so a
 * 20 Hz meter update never triggers per-bar layout passes. Under Reduce Motion the bars
 * hold one still arch instead of moving.
 */
@Composable
fun AidenAudioLevelMeter(
    levels: List<Float>,
    modifier: Modifier = Modifier,
    barCount: Int = 5,
    barWidth: Dp = 4.dp,
    maxHeight: Dp = 24.dp,
    tint: Color? = null
) {
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    val heights = if (reduceMotion) {
        AidenAudioLevelMeterModel.stillHeights(levels, barCount)
    } else {
        AidenAudioLevelMeterModel.barHeights(levels, barCount)
    }
    val barStates: List<State<Float>> = List(heights.size) { index ->
        animateFloatAsState(
            targetValue = heights[index],
            animationSpec = AidenMotion.snappy(reduceMotion),
            label = "audio_level_bar_$index"
        )
    }
    val barColor = tint ?: palette.foreground
    val totalWidth = if (heights.isEmpty()) {
        0.dp
    } else {
        barWidth * (heights.size + (heights.size - 1) * 0.75f)
    }
    Canvas(
        modifier = modifier
            .width(totalWidth)
            .height(maxHeight)
            .clearAndSetSemantics {}
    ) {
        val barWidthPx = barWidth.toPx()
        val gapPx = barWidthPx * 0.75f
        val corner = CornerRadius(barWidthPx / 2f, barWidthPx / 2f)
        val fullHeight = size.height
        barStates.forEachIndexed { index, state ->
            val fraction = state.value.coerceIn(0f, 1f)
            val barHeight = max(barWidthPx, fullHeight * fraction)
            drawRoundRect(
                color = barColor,
                topLeft = Offset(index * (barWidthPx + gapPx), (fullHeight - barHeight) / 2f),
                size = Size(barWidthPx, barHeight),
                cornerRadius = corner
            )
        }
    }
}

/**
 * Bridges the live chat controller's meter to the composer without forcing existing
 * callers to thread the controller through. New callers may pass `voiceController`
 * explicitly; when they do not, the most recent controller publishes here.
 */
internal object ComposerVoiceMeterBus {
    private val _snapshot = MutableStateFlow(AidenVoiceMeterSnapshot())
    val snapshot: StateFlow<AidenVoiceMeterSnapshot> = _snapshot.asStateFlow()
    private val _level = MutableStateFlow(0f)
    val level: StateFlow<Float> = _level.asStateFlow()
    private val _levels = MutableStateFlow<List<Float>>(emptyList())
    val levels: StateFlow<List<Float>> = _levels.asStateFlow()

    private val attached = mutableListOf<WeakReference<ComposerVoiceInputController>>()

    @Synchronized
    fun attach(controller: ComposerVoiceInputController) {
        attached.removeAll { it.get() == null || it.get() === controller }
        attached.add(WeakReference(controller))
        publishLocked(controller.currentMeterSnapshot())
    }

    @Synchronized
    fun detach(controller: ComposerVoiceInputController) {
        attached.removeAll { it.get() == null || it.get() === controller }
        val active = activeControllerLocked()
        publishLocked(active?.currentMeterSnapshot() ?: AidenVoiceMeterSnapshot())
    }

    @Synchronized
    fun publish(controller: ComposerVoiceInputController, snapshot: AidenVoiceMeterSnapshot) {
        if (activeControllerLocked() === controller) publishLocked(snapshot)
    }

    @Synchronized
    fun activeController(): ComposerVoiceInputController? = activeControllerLocked()

    private fun activeControllerLocked(): ComposerVoiceInputController? {
        val iterator = attached.iterator()
        while (iterator.hasNext()) {
            val controller = iterator.next().get()
            if (controller == null || controller.isDestroyed) iterator.remove()
        }
        return attached.lastOrNull()?.get()
    }

    private fun publishLocked(snapshot: AidenVoiceMeterSnapshot) {
        if (_snapshot.value != snapshot) _snapshot.value = snapshot
        if (_level.value != snapshot.level) _level.value = snapshot.level
        if (_levels.value != snapshot.levels) _levels.value = snapshot.levels
    }
}
