package sbtbiswas.AidenOnTheGo.features.livevoice

import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.runtime.Composable
import androidx.compose.runtime.State
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.unit.dp
import sbtbiswas.AidenOnTheGo.config.AidenPalette
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import sbtbiswas.AidenOnTheGo.ui.theme.aidenReduceMotion
import kotlin.math.cos
import kotlin.math.sin

internal object AidenLiveVoiceOrbMotion {
    const val PERIOD_MILLIS = 3_600
    const val SMOOTHING = 0.2f
    const val RING_POINTS = 64
    const val TAU = 6.2831855f
}

/** The colors and energy profile of the orb for one phase. */
internal data class AidenLiveVoiceOrbAppearance(
    val primary: Color,
    val secondary: Color,
    /** Relative speed of the aurora drift; calm phases move slowly. */
    val tempo: Float,
    /** Resting radius share of the orb. */
    val baseScale: Float,
    /** How strongly the live voice level swells the orb. */
    val reactivity: Float,
    /** Maximum alpha of the outer halo. */
    val haloAlpha: Float
)

/**
 * Resolves the orb's palette per phase, honoring the live-work activity hue, the reading
 * success hue, the danger hue and the muted neutral. Colors come only from [AidenPalette] so all
 * theme presets, including Monochrome, keep the orb legible.
 */
internal fun aidenLiveVoiceOrbAppearance(
    phase: AidenLiveVoiceUiPhase,
    isMuted: Boolean,
    palette: AidenPalette
): AidenLiveVoiceOrbAppearance = when {
    isMuted && phase.isLive -> AidenLiveVoiceOrbAppearance(
        primary = palette.secondary,
        secondary = palette.secondary,
        tempo = 0.35f,
        baseScale = 0.86f,
        reactivity = 0.25f,
        haloAlpha = 0.10f
    )
    else -> when (phase) {
        AidenLiveVoiceUiPhase.LISTENING -> AidenLiveVoiceOrbAppearance(
            primary = palette.activity,
            secondary = palette.accent,
            tempo = 1f,
            baseScale = 0.94f,
            reactivity = 1f,
            haloAlpha = 0.30f
        )
        AidenLiveVoiceUiPhase.SPEAKING -> AidenLiveVoiceOrbAppearance(
            primary = palette.accent,
            secondary = palette.success,
            tempo = 1.35f,
            baseScale = 0.98f,
            reactivity = 1.2f,
            haloAlpha = 0.34f
        )
        AidenLiveVoiceUiPhase.THINKING,
        AidenLiveVoiceUiPhase.CONNECTING,
        AidenLiveVoiceUiPhase.RECONNECTING -> AidenLiveVoiceOrbAppearance(
            primary = palette.activity,
            secondary = palette.accent,
            tempo = 0.42f,
            baseScale = 0.88f,
            reactivity = 0.35f,
            haloAlpha = 0.16f
        )
        AidenLiveVoiceUiPhase.ERROR -> AidenLiveVoiceOrbAppearance(
            primary = palette.danger,
            secondary = palette.danger,
            tempo = 0.25f,
            baseScale = 0.84f,
            reactivity = 0.1f,
            haloAlpha = 0.16f
        )
        AidenLiveVoiceUiPhase.IDLE,
        AidenLiveVoiceUiPhase.ENDED -> AidenLiveVoiceOrbAppearance(
            primary = palette.secondary,
            secondary = palette.secondary,
            tempo = 0.25f,
            baseScale = 0.84f,
            reactivity = 0.15f,
            haloAlpha = 0.10f
        )
    }
}

/**
 * A premium aurora voice orb drawn in a single [Canvas]. The voice level is read from
 * [levelProvider] strictly inside the draw phase, and the slow aurora turn comes from an
 * infinite-transition state also read only in draw, so level ticks redraw the orb without a
 * single Compose recomposition. Under Reduce Motion no infinite transition runs: the orb becomes
 * a clean static set of concentric rings whose radius and core still reflect the phase and level.
 *
 * The orb is decorative; its status is announced by the screen's live-region caption.
 */
@Composable
fun AidenLiveVoiceOrb(
    phase: AidenLiveVoiceUiPhase,
    isMuted: Boolean,
    levelProvider: () -> Float,
    modifier: Modifier = Modifier
) {
    val palette = AidenTheme.palette
    val reduceMotion = aidenReduceMotion()
    val appearance = aidenLiveVoiceOrbAppearance(phase, isMuted, palette)
    val motion: State<Float>? = if (reduceMotion) {
        null
    } else {
        rememberInfiniteTransition(label = "live_voice_orb").animateFloat(
            initialValue = 0f,
            targetValue = 1f,
            animationSpec = infiniteRepeatable(
                animation = tween(
                    durationMillis = AidenLiveVoiceOrbMotion.PERIOD_MILLIS,
                    easing = LinearEasing
                ),
                repeatMode = RepeatMode.Restart
            ),
            label = "live_voice_orb_turn"
        )
    }
    val smoothed = remember { FloatArray(1) }

    Canvas(modifier = modifier.clearAndSetSemantics {}) {
        val raw = levelProvider()
        val target = if (raw.isFinite()) raw.coerceIn(0f, 1f) else 0f
        if (reduceMotion) {
            smoothed[0] = target
            drawStaticOrb(appearance, target)
        } else {
            smoothed[0] += (target - smoothed[0]) * AidenLiveVoiceOrbMotion.SMOOTHING
            val level = smoothed[0].coerceIn(0f, 1f)
            val orbit = motion?.value ?: 0f
            drawAnimatedOrb(appearance, level, orbit)
        }
    }
}

private fun DrawScope.drawStaticOrb(
    appearance: AidenLiveVoiceOrbAppearance,
    level: Float
) {
    val radius = size.minDimension / 2f
    if (radius <= 0f) return
    val center = Offset(size.width / 2f, size.height / 2f)
    val energy = level.coerceIn(0f, 1f)
    val phaseLift = ((appearance.baseScale - 0.84f) * 0.35f).coerceAtLeast(0f)
    val scale = 1f + phaseLift + energy * 0.10f * appearance.reactivity

    drawCircle(
        brush = Brush.radialGradient(
            colors = listOf(
                appearance.primary.copy(alpha = appearance.haloAlpha),
                appearance.secondary.copy(alpha = appearance.haloAlpha * 0.4f),
                Color.Transparent
            ),
            center = center,
            radius = radius
        ),
        radius = radius,
        center = center
    )

    val outer = radius * 0.74f * scale
    val middle = radius * 0.52f * scale
    val inner = radius * 0.28f * scale
    drawCircle(
        color = appearance.primary.copy(alpha = 0.85f),
        radius = outer,
        center = center,
        style = Stroke(width = 2.dp.toPx())
    )
    drawCircle(
        color = appearance.secondary.copy(alpha = 0.62f),
        radius = middle,
        center = center,
        style = Stroke(width = 2.dp.toPx())
    )
    drawCircle(
        brush = Brush.radialGradient(
            colors = listOf(
                appearance.primary.copy(alpha = 0.92f),
                appearance.secondary.copy(alpha = 0.72f),
                appearance.primary.copy(alpha = 0.35f)
            ),
            center = center,
            radius = inner
        ),
        radius = inner,
        center = center
    )
    drawCircle(
        color = Color.White.copy(alpha = 0.22f),
        radius = inner * 0.36f,
        center = Offset(center.x - inner * 0.22f, center.y - inner * 0.26f)
    )
}

private fun DrawScope.drawAnimatedOrb(
    appearance: AidenLiveVoiceOrbAppearance,
    level: Float,
    orbit: Float
) {
    val radius = size.minDimension / 2f
    if (radius <= 0f) return
    val center = Offset(size.width / 2f, size.height / 2f)
    val turn = orbit * AidenLiveVoiceOrbMotion.TAU
    val energy = (level * appearance.reactivity).coerceIn(0f, 1.2f)
    val breath = 0.5f - 0.5f * cos(turn * appearance.tempo)
    val scale = appearance.baseScale + energy * 0.14f + breath * 0.025f

    // Wide aurora halo.
    val haloRadius = radius * (0.96f + energy * 0.05f)
    drawCircle(
        brush = Brush.radialGradient(
            colors = listOf(
                appearance.primary.copy(alpha = appearance.haloAlpha * (0.8f + 0.4f * breath)),
                appearance.secondary.copy(alpha = appearance.haloAlpha * 0.45f),
                Color.Transparent
            ),
            center = center,
            radius = haloRadius
        ),
        radius = haloRadius,
        center = center
    )

    // Three aura blobs drifting around the core.
    val blobRadius = radius * (0.46f + energy * 0.08f)
    val blobOrbit = radius * (0.18f + 0.04f * energy)
    val blobTurn = turn * (0.55f + appearance.tempo * 0.45f)
    for (index in 0 until 3) {
        val angle = blobTurn + index * (AidenLiveVoiceOrbMotion.TAU / 3f)
        val blobCenter = Offset(
            x = center.x + cos(angle) * blobOrbit,
            y = center.y + sin(angle) * blobOrbit
        )
        val blobColor = if (index % 2 == 0) appearance.primary else appearance.secondary
        drawCircle(
            brush = Brush.radialGradient(
                colors = listOf(
                    blobColor.copy(alpha = 0.55f),
                    blobColor.copy(alpha = 0f)
                ),
                center = blobCenter,
                radius = blobRadius
            ),
            radius = blobRadius,
            center = blobCenter
        )
    }

    // Harmonic rings that ripple with the voice.
    val ringShares = floatArrayOf(0.82f, 0.62f, 0.42f)
    for (ring in ringShares.indices) {
        val base = radius * ringShares[ring] * scale
        val ringPhase = turn * (0.7f + ring * 0.15f) * (0.6f + appearance.tempo * 0.4f)
        val amplitude = base * (0.025f + 0.045f * energy)
        val lobes = 3f + ring * 1.5f
        val path = Path()
        val points = AidenLiveVoiceOrbMotion.RING_POINTS
        for (index in 0 until points) {
            val theta = index.toFloat() / points * AidenLiveVoiceOrbMotion.TAU
            val wave = sin(theta * lobes + ringPhase + ring * 1.3f)
            val ringRadius = base + amplitude * wave
            val x = center.x + cos(theta) * ringRadius
            val y = center.y + sin(theta) * ringRadius
            if (index == 0) path.moveTo(x, y) else path.lineTo(x, y)
        }
        path.close()
        val ringColor = if (ring == 1) appearance.secondary else appearance.primary
        val ringAlpha = when (ring) {
            0 -> 0.85f
            1 -> 0.62f
            else -> 0.45f
        }
        val strokeWidth = if (ring == 2) 1.5.dp.toPx() else 2.dp.toPx()
        drawPath(
            path = path,
            color = ringColor.copy(alpha = ringAlpha),
            style = Stroke(width = strokeWidth, cap = StrokeCap.Round)
        )
    }

    // Glowing core with a soft highlight.
    val coreRadius = radius * (0.26f + energy * 0.06f)
    drawCircle(
        brush = Brush.radialGradient(
            colors = listOf(
                appearance.secondary.copy(alpha = 0.95f),
                appearance.primary.copy(alpha = 0.90f),
                appearance.primary.copy(alpha = 0.35f)
            ),
            center = center,
            radius = coreRadius
        ),
        radius = coreRadius,
        center = center
    )
    val highlightCenter = Offset(
        x = center.x - coreRadius * 0.28f,
        y = center.y - coreRadius * 0.32f
    )
    drawCircle(
        brush = Brush.radialGradient(
            colors = listOf(Color.White.copy(alpha = 0.50f), Color.Transparent),
            center = highlightCenter,
            radius = coreRadius * 0.75f
        ),
        radius = coreRadius,
        center = center
    )
}
