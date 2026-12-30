package sbtbiswas.AidenOnTheGo.features.livevoice

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.withFrameMillis
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotAvatarState
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotSemanticAvatarView
import sbtbiswas.AidenOnTheGo.models.AidenBotAvatarColor
import sbtbiswas.AidenOnTheGo.models.AidenBotAvatarRecipe
import sbtbiswas.AidenOnTheGo.models.AidenBotAvatarShape
import sbtbiswas.AidenOnTheGo.models.AidenBotSemanticAvatar
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import kotlin.math.abs
import kotlin.math.exp

internal object AidenLiveVoiceRingMetrics {
    const val OUTER_ALPHA = 0.05f
    const val INNER_ALPHA = 0.08f
    const val OUTER_SWELL_GAIN = 0.08f
    const val INNER_SWELL_GAIN = 0.05f
    const val INNER_INSET_RATIO = 0.11f
    const val AVATAR_SIZE_RATIO = 0.43f
    const val SMOOTHING_TAU_MS = 60f
}

/** Maps a Live Voice call phase onto Aiden's pixel-art Bot sprite state, matching iOS. */
internal fun aidenLiveVoiceAvatarState(phase: AidenLiveVoiceUiPhase): AidenBotAvatarState = when (phase) {
    AidenLiveVoiceUiPhase.CONNECTING,
    AidenLiveVoiceUiPhase.RECONNECTING,
    AidenLiveVoiceUiPhase.THINKING -> AidenBotAvatarState.THINKING
    AidenLiveVoiceUiPhase.LISTENING -> AidenBotAvatarState.WAITING
    AidenLiveVoiceUiPhase.SPEAKING -> AidenBotAvatarState.WRITING
    AidenLiveVoiceUiPhase.IDLE,
    AidenLiveVoiceUiPhase.ENDED,
    AidenLiveVoiceUiPhase.ERROR -> AidenBotAvatarState.IDLE
}

/** Outer ring scale (`1f + swell * 0.08f`), held still at `1f` under Reduce Motion. */
internal fun aidenLiveVoiceOuterRingScale(swell: Float, reduceMotion: Boolean): Float {
    if (reduceMotion) return 1f
    val clamped = if (swell.isFinite()) swell.coerceIn(0f, 1f) else 0f
    return 1f + clamped * AidenLiveVoiceRingMetrics.OUTER_SWELL_GAIN
}

/** Inner ring scale (`1f + swell * 0.05f`), held still at `1f` under Reduce Motion. */
internal fun aidenLiveVoiceInnerRingScale(swell: Float, reduceMotion: Boolean): Float {
    if (reduceMotion) return 1f
    val clamped = if (swell.isFinite()) swell.coerceIn(0f, 1f) else 0f
    return 1f + clamped * AidenLiveVoiceRingMetrics.INNER_SWELL_GAIN
}

private val AidenSkyOrbAvatar = AidenBotSemanticAvatar.Recipe(
    AidenBotAvatarRecipe(
        shape = AidenBotAvatarShape.ORB,
        color = AidenBotAvatarColor.SKY
    )
)

/**
 * Aiden's sky-blue pixel-art Bot sprite centered inside two concentric translucent rings,
 * matching iOS `AidenLiveVoiceAvatarRings`. Voice levels are read strictly in the draw phase via
 * [graphicsLayer] so level ticks never trigger Compose recomposition; under Reduce Motion the
 * rings stay completely still (`swell = 0f`).
 */
@Composable
fun AidenLiveVoiceAvatarRings(
    levelProvider: () -> Float,
    avatarState: AidenBotAvatarState,
    size: Dp,
    modifier: Modifier = Modifier,
    isActive: Boolean = true
) {
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    val currentLevelProvider by rememberUpdatedState(levelProvider)
    val smoothedSwell = remember { mutableFloatStateOf(0f) }

    LaunchedEffect(reduceMotion, isActive) {
        if (reduceMotion || !isActive) {
            smoothedSwell.floatValue = 0f
            return@LaunchedEffect
        }
        var lastFrameMs = withFrameMillis { it }
        while (true) {
            val nowMs = withFrameMillis { it }
            val dtMs = (nowMs - lastFrameMs).coerceIn(1L, 100L)
            lastFrameMs = nowMs
            val raw = currentLevelProvider()
            val target = if (raw.isFinite()) raw.coerceIn(0f, 1f) else 0f
            val current = smoothedSwell.floatValue
            val alpha = 1f - exp((-dtMs / AidenLiveVoiceRingMetrics.SMOOTHING_TAU_MS).toDouble()).toFloat()
            val next = current + (target - current) * alpha
            val snapped = if (abs(next - target) < 0.001f) target else next
            if (snapped != current) {
                smoothedSwell.floatValue = snapped
            }
        }
    }

    Box(
        modifier = modifier
            .size(size)
            .clearAndSetSemantics {},
        contentAlignment = Alignment.Center
    ) {
        Box(
            modifier = Modifier
                .fillMaxSize()
                .graphicsLayer {
                    val scale = aidenLiveVoiceOuterRingScale(smoothedSwell.floatValue, reduceMotion)
                    scaleX = scale
                    scaleY = scale
                }
                .background(palette.foreground.copy(alpha = AidenLiveVoiceRingMetrics.OUTER_ALPHA), CircleShape)
        )
        Box(
            modifier = Modifier
                .fillMaxSize()
                .padding(size * AidenLiveVoiceRingMetrics.INNER_INSET_RATIO)
                .graphicsLayer {
                    val scale = aidenLiveVoiceInnerRingScale(smoothedSwell.floatValue, reduceMotion)
                    scaleX = scale
                    scaleY = scale
                }
                .background(palette.foreground.copy(alpha = AidenLiveVoiceRingMetrics.INNER_ALPHA), CircleShape)
        )
        AidenBotSemanticAvatarView(
            avatar = AidenSkyOrbAvatar,
            name = "Aiden",
            size = size * AidenLiveVoiceRingMetrics.AVATAR_SIZE_RATIO,
            state = avatarState
        )
    }
}

/**
 * Compatibility entry point delegating directly to [AidenLiveVoiceAvatarRings] so existing
 * callers and tests continue to work without changes.
 */
@Composable
fun AidenLiveVoiceOrb(
    phase: AidenLiveVoiceUiPhase,
    isMuted: Boolean,
    levelProvider: () -> Float,
    modifier: Modifier = Modifier
) {
    val avatarState = aidenLiveVoiceAvatarState(phase)
    val isActive = phase.isLive && !isMuted
    BoxWithConstraints(
        modifier = modifier,
        contentAlignment = Alignment.Center
    ) {
        val resolvedSize = when {
            maxWidth != Dp.Infinity && maxHeight != Dp.Infinity -> minOf(maxWidth, maxHeight)
            maxWidth != Dp.Infinity -> maxWidth
            maxHeight != Dp.Infinity -> maxHeight
            else -> 280.dp
        }
        AidenLiveVoiceAvatarRings(
            levelProvider = { if (isMuted) 0f else levelProvider() },
            avatarState = avatarState,
            size = resolvedSize,
            isActive = isActive
        )
    }
}
