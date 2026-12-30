package sbtbiswas.AidenOnTheGo.ui.theme

import android.accessibilityservice.AccessibilityServiceInfo
import android.app.Activity
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.os.Build
import android.os.PowerManager
import android.view.accessibility.AccessibilityManager
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.snap
import androidx.compose.animation.core.tween
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.material3.LocalContentColor
import androidx.compose.runtime.ReadOnlyComposable
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.compositeOver
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.text.PlatformTextStyle
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.style.LineHeightStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.content.ContextCompat
import androidx.core.view.WindowCompat
import sbtbiswas.AidenOnTheGo.config.*
import kotlin.math.PI
import kotlin.math.cos
import kotlin.math.floor
import kotlin.math.roundToInt
import kotlin.math.sin

/** Live work signal driving Home's bottom ambient light, matching iOS `AidenAmbientActivity`. */
enum class AidenAmbientActivity {
    IDLE,
    WORKING,
    NEEDS_YOU,
    FINISHED,
    LISTENING
}

val LocalAidenAmbientActivity = compositionLocalOf { AidenAmbientActivity.IDLE }

val LocalAidenPalette = staticCompositionLocalOf {
    AidenThemeCatalog.palette(AidenThemePresetID.AIDEN, false)
}

val LocalAidenAppearanceConfig = staticCompositionLocalOf {
    AidenAppearanceConfig()
}

/** Aiden's semantic haptic lane, gated by [AidenAppearanceConfig.hapticsEnabled]. */
val LocalAidenHaptics = staticCompositionLocalOf {
    AidenHapticCenter()
}

/** `outlineVariant` (Material's divider role) is a soft separator: secondary at this alpha. */
private const val SeparatorAlpha = 0.18f

/**
 * Material 3 corner scale. Screens take radii from `MaterialTheme.shapes` (or the
 * `AidenShape` component tokens built on it) instead of literal `RoundedCornerShape`s.
 */
val AidenShapes = Shapes(
    extraSmall = RoundedCornerShape(4.dp),
    small = RoundedCornerShape(8.dp),
    medium = RoundedCornerShape(12.dp),
    large = RoundedCornerShape(16.dp),
    extraLarge = RoundedCornerShape(28.dp)
)

object AidenTheme {
    val palette: AidenPalette
        @Composable
        @ReadOnlyComposable
        get() = LocalAidenPalette.current

    val config: AidenAppearanceConfig
        @Composable
        @ReadOnlyComposable
        get() = LocalAidenAppearanceConfig.current
}

@Composable
fun AidenTheme(
    config: AidenAppearanceConfig = AidenAppearanceConfig(),
    content: @Composable () -> Unit
) {
    val isDark = aidenUsesDarkColors(config.mode)

    val basePalette = aidenPresetPalette(config.preset, isDark)
    val palette = remember(basePalette, config.contrast) {
        basePalette.applyingContrast(
            config.contrast.coerceIn(0, 100),
            baseline = basePalette.defaultContrastBaseline
        )
    }

    val view = LocalView.current
    val haptics = remember(view, config.hapticsEnabled) { AidenHapticCenter(view, config.hapticsEnabled) }
    if (!view.isInEditMode) {
        SideEffect {
            val window = (view.context as? Activity)?.window
            if (window != null) {
                window.decorView.setBackgroundColor(palette.canvas.toArgb())

                val insetsController = WindowCompat.getInsetsController(window, view)
                insetsController.isAppearanceLightStatusBars = !isDark
                insetsController.isAppearanceLightNavigationBars = !isDark
            }
        }
    }

    val colorScheme = remember(palette, isDark) { aidenColorScheme(palette, isDark) }

    val typography = remember(config.fontSize) { aidenTypography(config.fontSize.scaleFactor) }

    CompositionLocalProvider(
        LocalAidenPalette provides palette,
        LocalAidenAppearanceConfig provides config,
        LocalAidenHaptics provides haptics
    ) {
        MaterialTheme(
            colorScheme = colorScheme,
            typography = typography,
            shapes = AidenShapes
        ) {
            // Typography carries no colour, so Text inherits LocalContentColor: foreground
            // here, onSurface in surfaces, and the solid-fill content color inside filled
            // buttons; containers still supply their own content color.
            CompositionLocalProvider(LocalContentColor provides palette.foreground) {
                Box {
                    AidenAmbientBackdrop(Modifier.matchParentSize())
                    content()
                }
            }
        }
    }
}

/** How the ambient backdrop may draw right now, matching iOS `AidenAuroraRendering`. */
enum class AidenAuroraRendering {
    /** Not drawn at all: level is Off or Battery Saver is on. */
    HIDDEN,
    /** Frozen dimmed still gradient: Reduce Motion or TalkBack is active. */
    STILL,
    /** Gently drifting bottom mesh wash. */
    ANIMATED
}

/** Rendering gate combining user preference, Battery Saver, Reduce Motion, and TalkBack. */
data class AidenAmbientGate(
    val level: AidenAuroraLevel,
    val powerSaveMode: Boolean,
    val reduceMotion: Boolean,
    val talkBackEnabled: Boolean
) {
    val rendering: AidenAuroraRendering
        get() = when {
            level == AidenAuroraLevel.OFF || powerSaveMode -> AidenAuroraRendering.HIDDEN
            reduceMotion || talkBackEnabled -> AidenAuroraRendering.STILL
            else -> AidenAuroraRendering.ANIMATED
        }

    val stillScale: Float
        get() = if (rendering == AidenAuroraRendering.STILL) STILL_DIMMING else 1f

    companion object {
        const val STILL_DIMMING = 0.6f
    }
}

/** Palette hue and relative strength for each [AidenAmbientActivity], matching iOS `AidenAuroraTone`. */
internal data class AidenAuroraTone(
    val hue: Hue,
    val intensity: Float,
    val speed: Float
) {
    enum class Hue { SECONDARY, ACTIVITY, WARNING, SUCCESS }

    fun baseHex(palette: AidenPalette): String = when (hue) {
        Hue.SECONDARY -> palette.secondaryHex
        Hue.ACTIVITY -> palette.activityHex
        Hue.WARNING -> palette.warningHex
        Hue.SUCCESS -> palette.successHex
    }

    /** Centre, lighter edge, and darker edge hexes drawn by the radial mesh blobs. */
    fun drawnHexes(palette: AidenPalette): Triple<String, String, String> {
        val base = baseHex(palette)
        return Triple(
            base,
            AidenPalette.mixHex(base, "#FFFFFF", EDGE_SHADE),
            AidenPalette.mixHex(base, "#000000", EDGE_SHADE)
        )
    }

    companion object {
        private const val BRIGHTEST = 0.95f
        const val EDGE_SHADE = 0.16

        fun of(activity: AidenAmbientActivity): AidenAuroraTone = when (activity) {
            AidenAmbientActivity.IDLE -> AidenAuroraTone(Hue.SECONDARY, 0.32f / BRIGHTEST, 0.12f)
            AidenAmbientActivity.WORKING -> AidenAuroraTone(Hue.ACTIVITY, 0.80f / BRIGHTEST, 0.50f)
            AidenAmbientActivity.NEEDS_YOU -> AidenAuroraTone(Hue.WARNING, 0.75f / BRIGHTEST, 0.30f)
            AidenAmbientActivity.FINISHED -> AidenAuroraTone(Hue.SUCCESS, 0.65f / BRIGHTEST, 0.25f)
            AidenAmbientActivity.LISTENING -> AidenAuroraTone(Hue.ACTIVITY, 0.92f / BRIGHTEST, 0.60f)
        }
    }
}

/** Motion, activity mapping, and WCAG-safe opacity caps for the bottom ambient mesh wash. */
internal object AidenAmbientBackdropMotion {
    const val CROSSFADE_DURATION_MILLIS = 600
    const val DRIFT_PERIOD_MILLIS = 20_000
    const val BOTTOM_HEIGHT_SHARE = 0.45f
    const val MAX_BAND_HEIGHT_DP = 400f
    const val MINIMUM_FOREGROUND_CONTRAST = 4.5
    const val MINIMUM_SECONDARY_CONTRAST = 3.0

    /**
     * Resolves what the ambient wash displays for [activity]. Turning Follow activity off
     * keeps the backdrop idle except while voice input is actively listening.
     */
    fun resolveActivity(
        activity: AidenAmbientActivity,
        followsActivity: Boolean
    ): AidenAmbientActivity = when {
        followsActivity -> activity
        activity == AidenAmbientActivity.LISTENING -> AidenAmbientActivity.LISTENING
        else -> AidenAmbientActivity.IDLE
    }

    /**
     * Maximum contrast-safe opacity for [level] in [palette]. Every shade drawn across all
     * activities over both canvas and raised surfaces preserves >= 4.5:1 primary text contrast
     * and >= 3.0:1 secondary text contrast.
     */
    fun maximumOpacity(level: AidenAuroraLevel, palette: AidenPalette): Float {
        if (level == AidenAuroraLevel.OFF) return 0f
        val vividHundredths = legibleVividHundredths(palette)
        val subtleShare = AidenAuroraLevel.SUBTLE.nominalOpacity / AidenAuroraLevel.VIVID.nominalOpacity
        val subtleHundredths = floor(vividHundredths * subtleShare).toInt()
        val chosen = when (level) {
            AidenAuroraLevel.OFF -> 0
            AidenAuroraLevel.SUBTLE -> subtleHundredths
            AidenAuroraLevel.VIVID -> vividHundredths
        }
        return chosen / 100f
    }

    /** Legacy helper kept for compatibility; returns the contrast-safe cap for Subtle level. */
    fun contrastSafeTopAlpha(palette: AidenPalette): Float =
        maximumOpacity(AidenAuroraLevel.SUBTLE, palette)

    private fun legibleVividHundredths(palette: AidenPalette): Int {
        val drawnHexes = AidenAmbientActivity.entries.flatMap { activity ->
            val (centre, lighter, darker) = AidenAuroraTone.of(activity).drawnHexes(palette)
            listOf(centre, lighter, darker)
        }.distinct()
        val grounds = listOf(palette.canvasHex, palette.raisedHex)
        var hundredths = (AidenAuroraLevel.VIVID.nominalOpacity * 100.0).roundToInt()
        while (hundredths > 0) {
            val fraction = (hundredths / 100f).toDouble()
            val allPass = grounds.all { ground ->
                drawnHexes.all { shade ->
                    val washed = AidenPalette.mixHex(ground, shade, fraction)
                    isLegibleOver(washed, palette)
                }
            }
            if (allPass) return hundredths
            hundredths -= 1
        }
        return 0
    }

    fun isLegibleOver(groundHex: String, palette: AidenPalette): Boolean =
        AidenPalette.contrastRatio(palette.foregroundHex, groundHex) >= MINIMUM_FOREGROUND_CONTRAST &&
            AidenPalette.contrastRatio(palette.secondaryHex, groundHex) >= MINIMUM_SECONDARY_CONTRAST
}

internal fun isPowerSaveModeActive(context: Context): Boolean = runCatching {
    val powerManager = context.getSystemService(Context.POWER_SERVICE) as? PowerManager
    powerManager?.isPowerSaveMode == true
}.getOrDefault(false)

/** Reactively tracks Android Battery Saver (`PowerManager.isPowerSaveMode`). */
@Composable
internal fun rememberIsPowerSaveMode(): Boolean {
    val context = LocalContext.current
    var powerSave by remember(context) { mutableStateOf(isPowerSaveModeActive(context)) }
    DisposableEffect(context) {
        val receiver = object : BroadcastReceiver() {
            override fun onReceive(ctx: Context?, intent: Intent?) {
                powerSave = isPowerSaveModeActive(context)
            }
        }
        val registered = runCatching {
            ContextCompat.registerReceiver(
                context,
                receiver,
                IntentFilter(PowerManager.ACTION_POWER_SAVE_MODE_CHANGED),
                ContextCompat.RECEIVER_NOT_EXPORTED
            )
            true
        }.getOrDefault(false)
        onDispose {
            if (registered) {
                runCatching { context.unregisterReceiver(receiver) }
            }
        }
    }
    return powerSave
}

internal fun isScreenReaderActive(context: Context): Boolean = runCatching {
    val manager = context.getSystemService(Context.ACCESSIBILITY_SERVICE) as? AccessibilityManager
        ?: return false
    manager.isTouchExplorationEnabled ||
        manager.getEnabledAccessibilityServiceList(AccessibilityServiceInfo.FEEDBACK_SPOKEN).isNotEmpty()
}.getOrDefault(false)

/** Reactively tracks TalkBack / spoken-feedback screen readers. */
@Composable
internal fun rememberIsScreenReaderEnabled(): Boolean {
    val context = LocalContext.current
    var screenReader by remember(context) { mutableStateOf(isScreenReaderActive(context)) }
    DisposableEffect(context) {
        val manager = runCatching {
            context.getSystemService(Context.ACCESSIBILITY_SERVICE) as? AccessibilityManager
        }.getOrNull()
        val touchListener = AccessibilityManager.TouchExplorationStateChangeListener {
            screenReader = isScreenReaderActive(context)
        }
        val stateListener = AccessibilityManager.AccessibilityStateChangeListener {
            screenReader = isScreenReaderActive(context)
        }
        runCatching {
            manager?.addTouchExplorationStateChangeListener(touchListener)
            manager?.addAccessibilityStateChangeListener(stateListener)
        }
        onDispose {
            runCatching {
                manager?.removeTouchExplorationStateChangeListener(touchListener)
                manager?.removeAccessibilityStateChangeListener(stateListener)
            }
        }
    }
    return screenReader
}

/**
 * Activity-reactive ambient light tucked softly along the bottom 45% of the screen behind
 * content. Multi-blob radial mesh washes crossfade smoothly over 600ms as
 * [LocalAidenAmbientActivity] changes (when `auroraFollowsActivity` is enabled). Hidden when
 * set to Off or under Battery Saver, and frozen to a calm dimmed gradient under Reduce Motion
 * or TalkBack. All animation reads happen inside `drawBehind` so idle frames never recompose.
 */
@Composable
fun AidenAmbientBackdrop(modifier: Modifier = Modifier) {
    val config = LocalAidenAppearanceConfig.current
    val powerSaveMode = rememberIsPowerSaveMode()
    val reduceMotion = aidenReduceMotion()
    val talkBackEnabled = rememberIsScreenReaderEnabled()
    val gate = AidenAmbientGate(
        level = config.auroraLevel,
        powerSaveMode = powerSaveMode,
        reduceMotion = reduceMotion,
        talkBackEnabled = talkBackEnabled
    )
    if (gate.rendering == AidenAuroraRendering.HIDDEN) return

    val palette = LocalAidenPalette.current
    val rawActivity = LocalAidenAmbientActivity.current
    val shownActivity = AidenAmbientBackdropMotion.resolveActivity(rawActivity, config.auroraFollowsActivity)
    val tone = remember(shownActivity) { AidenAuroraTone.of(shownActivity) }
    val opacityCap = remember(config.auroraLevel, palette) {
        AidenAmbientBackdropMotion.maximumOpacity(config.auroraLevel, palette)
    }
    if (opacityCap <= 0f) return

    val (centreHex, lighterHex, darkerHex) = remember(tone, palette) { tone.drawnHexes(palette) }
    val targetCentre = remember(centreHex) { AidenPalette.hexToColor(centreHex) }
    val targetLighter = remember(lighterHex) { AidenPalette.hexToColor(lighterHex) }
    val targetDarker = remember(darkerHex) { AidenPalette.hexToColor(darkerHex) }
    val isAnimated = gate.rendering == AidenAuroraRendering.ANIMATED

    val colorSpec = if (isAnimated) {
        tween<Color>(
            durationMillis = AidenAmbientBackdropMotion.CROSSFADE_DURATION_MILLIS,
            easing = FastOutSlowInEasing
        )
    } else {
        snap()
    }
    val floatSpec = if (isAnimated) {
        tween<Float>(
            durationMillis = AidenAmbientBackdropMotion.CROSSFADE_DURATION_MILLIS,
            easing = FastOutSlowInEasing
        )
    } else {
        snap()
    }

    val centreColorState = animateColorAsState(targetCentre, colorSpec, label = "aurora_centre")
    val lighterColorState = animateColorAsState(targetLighter, colorSpec, label = "aurora_lighter")
    val darkerColorState = animateColorAsState(targetDarker, colorSpec, label = "aurora_darker")
    val alphaState = animateFloatAsState(
        targetValue = opacityCap * tone.intensity * gate.stillScale,
        animationSpec = floatSpec,
        label = "aurora_alpha"
    )
    val spreadState = animateFloatAsState(
        targetValue = config.auroraLevel.spread.toFloat(),
        animationSpec = floatSpec,
        label = "aurora_spread"
    )

    val phaseState = if (isAnimated) {
        rememberInfiniteTransition(label = "aiden_ambient_backdrop").animateFloat(
            initialValue = 0f,
            targetValue = (2.0 * PI).toFloat(),
            animationSpec = infiniteRepeatable(
                animation = tween(
                    durationMillis = AidenAmbientBackdropMotion.DRIFT_PERIOD_MILLIS,
                    easing = LinearEasing
                ),
                repeatMode = RepeatMode.Restart
            ),
            label = "aiden_ambient_backdrop_phase"
        )
    } else {
        null
    }

    Box(
        modifier = modifier
            .clearAndSetSemantics {}
            .drawBehind {
                if (size.width <= 0f || size.height <= 0f) return@drawBehind
                val maxBandPx = AidenAmbientBackdropMotion.MAX_BAND_HEIGHT_DP.dp.toPx()
                val bandHeight = minOf(maxBandPx, size.height * AidenAmbientBackdropMotion.BOTTOM_HEIGHT_SHARE)
                if (bandHeight <= 0f) return@drawBehind

                val effectiveAlpha = alphaState.value
                if (effectiveAlpha <= 0.001f) return@drawBehind

                val phase = phaseState?.value ?: 0f
                val spread = spreadState.value
                val centre = centreColorState.value
                val lighter = lighterColorState.value
                val darker = darkerColorState.value
                val bandTop = size.height - bandHeight
                val w = size.width
                val h = size.height

                // Calibrate overlapping blob weights so combined opacity never exceeds effectiveAlpha.
                val centreAlpha = effectiveAlpha * 0.52f
                val sideAlpha = effectiveAlpha * 0.36f
                val veilAlpha = effectiveAlpha * 0.22f

                clipRect(left = 0f, top = bandTop, right = w, bottom = h) {
                    val leftCenter = Offset(
                        x = w * (0.18f + 0.07f * spread * sin(phase + 1.1f)),
                        y = h - bandHeight * (0.08f + 0.05f * spread * cos(phase))
                    )
                    val leftRadius = maxOf(w * 0.48f, bandHeight * 0.78f)
                    drawRect(
                        brush = Brush.radialGradient(
                            0f to lighter.copy(alpha = sideAlpha),
                            0.55f to lighter.copy(alpha = sideAlpha * 0.4f),
                            1f to Color.Transparent,
                            center = leftCenter,
                            radius = leftRadius
                        ),
                        topLeft = Offset(0f, bandTop),
                        size = Size(w, bandHeight)
                    )

                    val rightCenter = Offset(
                        x = w * (0.82f - 0.07f * spread * cos(phase + 0.7f)),
                        y = h - bandHeight * (0.10f - 0.05f * spread * sin(phase))
                    )
                    val rightRadius = maxOf(w * 0.48f, bandHeight * 0.78f)
                    drawRect(
                        brush = Brush.radialGradient(
                            0f to darker.copy(alpha = sideAlpha),
                            0.55f to darker.copy(alpha = sideAlpha * 0.4f),
                            1f to Color.Transparent,
                            center = rightCenter,
                            radius = rightRadius
                        ),
                        topLeft = Offset(0f, bandTop),
                        size = Size(w, bandHeight)
                    )

                    val middleCenter = Offset(
                        x = w * (0.50f + 0.08f * spread * cos(phase * 0.8f)),
                        y = h - bandHeight * (0.14f + 0.06f * spread * sin(phase))
                    )
                    val middleRadius = maxOf(w * 0.56f, bandHeight * 0.84f)
                    drawRect(
                        brush = Brush.radialGradient(
                            0f to centre.copy(alpha = centreAlpha),
                            0.55f to centre.copy(alpha = centreAlpha * 0.42f),
                            1f to Color.Transparent,
                            center = middleCenter,
                            radius = middleRadius
                        ),
                        topLeft = Offset(0f, bandTop),
                        size = Size(w, bandHeight)
                    )

                    // Soft vertical fade mask ensures the top of the 45% band dissolves smoothly.
                    drawRect(
                        brush = Brush.verticalGradient(
                            0f to Color.Transparent,
                            0.65f to centre.copy(alpha = veilAlpha * 0.35f),
                            1f to centre.copy(alpha = veilAlpha),
                            startY = bandTop,
                            endY = h
                        ),
                        topLeft = Offset(0f, bandTop),
                        size = Size(w, bandHeight)
                    )
                }
            }
    )
}

/** Whether [mode] shows the dark look right now: System follows the device. */
@Composable
fun aidenUsesDarkColors(mode: AidenAppearanceMode): Boolean = aidenUsesDarkColors(mode, isSystemInDarkTheme())

/** Whether [mode] shows the dark look on a device whose own scheme is [systemDark]. */
fun aidenUsesDarkColors(mode: AidenAppearanceMode, systemDark: Boolean): Boolean = when (mode) {
    AidenAppearanceMode.SYSTEM -> systemDark
    AidenAppearanceMode.LIGHT -> false
    AidenAppearanceMode.DARK -> true
}

/**
 * Palette for [preset]. The dynamic preset derives one from the device's Material You
 * scheme on Android 12+; below that (or in previews) it falls back to the Aiden palette.
 */
@Composable
fun aidenPresetPalette(preset: AidenThemePresetID, isDark: Boolean): AidenPalette {
    if (!preset.isDynamic || Build.VERSION.SDK_INT < Build.VERSION_CODES.S) {
        return AidenThemeCatalog.palette(preset, isDark)
    }
    val context = LocalContext.current
    return remember(context, isDark) {
        val scheme = if (isDark) dynamicDarkColorScheme(context) else dynamicLightColorScheme(context)
        aidenDynamicPalette(scheme, isDark)
    }
}

/**
 * Maps a Material You [scheme] onto Aiden's palette slots so every screen follows it:
 * the canvas is the base surface, the sidebar and raised cards step through the container
 * tones the same way Aiden's own palettes do, and accent and danger take the primary and
 * error roles. Material has no success or warning roles, so those keep Aiden's semantic
 * colors for the mode.
 */
fun aidenDynamicPalette(scheme: ColorScheme, isDark: Boolean): AidenPalette {
    val semantic = AidenThemeCatalog.palette(AidenThemePresetID.AIDEN, isDark)
    fun hex(color: Color) = String.format("#%06X", color.toArgb() and 0xFFFFFF)
    return AidenPalette(
        canvasHex = hex(scheme.surface),
        sidebarHex = hex(if (isDark) scheme.surfaceContainerLow else scheme.surfaceContainer),
        raisedHex = hex(if (isDark) scheme.surfaceContainer else scheme.surfaceContainerLowest),
        foregroundHex = hex(scheme.onSurface),
        secondaryHex = hex(scheme.onSurfaceVariant),
        accentHex = hex(scheme.primary),
        successHex = semantic.successHex,
        warningHex = semantic.warningHex,
        dangerHex = hex(scheme.error),
        isDark = isDark
    )
}

/**
 * Maps an Aiden palette onto every Material color role. Container roles are opaque tones
 * composited over the surface they sit on, so pairs such as `primaryContainer` /
 * `onPrimaryContainer` keep their contrast on any background, and `outline` /
 * `outlineVariant` give switches, dividers, and checkboxes a visible boundary.
 *
 * `primary` and `error` stay the bright accent and danger because Material also draws them
 * as ink: text-button labels, the caret, radios, progress and error text. Labelled solid
 * fills (filled buttons, FABs, checked switches and checkboxes, bubbles) take their colors
 * from [AidenPalette.accentFill] / [AidenPalette.dangerFill] through the Expressive helpers
 * (`aidenFilledButtonColors()`, `aidenSwitchColors()`, ...), which deepen the hue just
 * enough for white labels to reach 4.5:1. `onPrimary` / `onError` remain the readable ink for
 * any Material default that still fills with the bright role.
 */
fun aidenColorScheme(palette: AidenPalette, isDark: Boolean): ColorScheme {
    val tones = aidenTonalSurfaces(palette, isDark)
    val base = palette.sidebar
    fun tint(color: Color, alpha: Float) = color.copy(alpha = alpha).compositeOver(base)
    val primaryContainer = tint(palette.accent, if (isDark) 0.24f else 0.14f)
    val secondary = palette.accent.copy(alpha = 0.72f).compositeOver(palette.secondary)
    val secondaryContainer = tint(palette.accent, if (isDark) 0.18f else 0.10f)
    val tertiaryContainer = tint(palette.success, if (isDark) 0.22f else 0.12f)
    val errorContainer = tint(palette.danger, if (isDark) 0.22f else 0.12f)
    val outline = palette.foreground.copy(alpha = if (isDark) 0.50f else 0.55f).compositeOver(base)
    // Soft separator for dividers and menu rules (Untitled: secondary @ 18%).
    val outlineVariant = palette.secondary.copy(alpha = SeparatorAlpha).compositeOver(base)
    val seed = if (isDark) darkColorScheme() else lightColorScheme()
    return seed.copy(
        primary = palette.accent,
        onPrimary = palette.onAccent,
        primaryContainer = primaryContainer,
        onPrimaryContainer = palette.foreground,
        inversePrimary = palette.accent,
        secondary = secondary,
        onSecondary = AidenPalette.readableOn(secondary),
        secondaryContainer = secondaryContainer,
        onSecondaryContainer = palette.foreground,
        tertiary = palette.success,
        onTertiary = AidenPalette.readableOn(palette.success),
        tertiaryContainer = tertiaryContainer,
        onTertiaryContainer = palette.foreground,
        background = palette.canvas,
        onBackground = palette.foreground,
        surface = palette.sidebar,
        onSurface = palette.foreground,
        // Distinct from every container tier so contentColorFor never maps a container to grey text.
        surfaceVariant = palette.foreground.copy(alpha = if (isDark) 0.10f else 0.07f).compositeOver(base),
        onSurfaceVariant = palette.secondary,
        surfaceTint = palette.accent,
        inverseSurface = palette.foreground,
        inverseOnSurface = palette.canvas,
        error = palette.danger,
        onError = AidenPalette.readableOn(palette.danger),
        errorContainer = errorContainer,
        onErrorContainer = palette.foreground,
        outline = outline,
        outlineVariant = outlineVariant,
        scrim = palette.scrim,
        surfaceBright = if (isDark) tones.highest else palette.raised,
        surfaceContainer = tones.container,
        surfaceContainerHigh = tones.high,
        surfaceContainerHighest = tones.highest,
        surfaceContainerLow = tones.low,
        surfaceContainerLowest = tones.lowest,
        surfaceDim = if (isDark) palette.canvas else tones.high
    )
}

/** The five Material container tiers Aiden derives from a palette. */
data class AidenTonalSurfaces(
    val lowest: Color,
    val low: Color,
    val container: Color,
    val high: Color,
    val highest: Color
)

/**
 * Builds a container hierarchy whose High and Highest tiers stay distinguishable from
 * raised cards in both modes. Dark mode lifts the raised tone with elevation luminosity;
 * light mode deepens the sidebar tone toward the foreground so tonal chips, selected
 * rows, and pressed fills remain visible on white cards.
 */
fun aidenTonalSurfaces(palette: AidenPalette, isDark: Boolean): AidenTonalSurfaces =
    if (isDark) {
        AidenTonalSurfaces(
            lowest = palette.canvas,
            low = palette.sidebar,
            container = palette.raised.withElevationLuminosity(2.dp, true),
            high = palette.raised.withElevationLuminosity(4.dp, true),
            highest = palette.raised.withElevationLuminosity(8.dp, true)
        )
    } else {
        AidenTonalSurfaces(
            lowest = palette.canvas,
            low = palette.sidebar,
            container = palette.raised,
            high = palette.foreground.copy(alpha = 0.045f).compositeOver(palette.sidebar),
            highest = palette.foreground.copy(alpha = 0.085f).compositeOver(palette.sidebar)
        )
    }

/**
 * Aiden's type scale. Display and headline roles use tighter optical tracking; body and
 * label roles open up slightly. Styles carry no color: Material components and
 * `LocalContentColor` decide it, so labels on filled buttons and chips stay readable. Every role trims font padding and centers glyphs inside
 * the line box so icon-and-label rows align on the cap height.
 *
 * Untitled type-step ratios (shared with desktop): body 14/20, small 12/16. bodyLarge
 * (the default text style) and labelLarge carry no colour so they inherit
 * LocalContentColor (onPrimary inside accent buttons).
 */
fun aidenTypography(scale: Float): Typography {
    val optical = LineHeightStyle(
        alignment = LineHeightStyle.Alignment.Center,
        trim = LineHeightStyle.Trim.Both
    )
    fun style(
        weight: FontWeight,
        size: Float,
        lineHeight: Float,
        tracking: Double
    ) = TextStyle(
        fontWeight = weight,
        fontSize = (size * scale).sp,
        lineHeight = (lineHeight * scale).sp,
        letterSpacing = tracking.sp,
        lineHeightStyle = optical,
        platformStyle = PlatformTextStyle(includeFontPadding = false)
    )
    return Typography(
        displayLarge = style(FontWeight.SemiBold, 44f, 50f, -0.9),
        displayMedium = style(FontWeight.SemiBold, 36f, 42f, -0.7),
        displaySmall = style(FontWeight.SemiBold, 32f, 38f, -0.6),
        headlineLarge = style(FontWeight.SemiBold, 28f, 34f, -0.45),
        headlineMedium = style(FontWeight.SemiBold, 24f, 30f, -0.25),
        headlineSmall = style(FontWeight.Medium, 20f, 26f, -0.1),
        titleLarge = style(FontWeight.Medium, 20f, 26f, -0.1),
        titleMedium = style(FontWeight.SemiBold, 16f, 22f, 0.1),
        titleSmall = style(FontWeight.Medium, 14f, 20f, 0.1),
        bodyLarge = style(FontWeight.Normal, 16f, 25f, 0.1),
        bodyMedium = style(FontWeight.Normal, 14f, 20f, 0.25),
        bodySmall = style(FontWeight.Normal, 12f, 16f, 0.3),
        labelLarge = style(FontWeight.SemiBold, 14f, 20f, 0.1),
        labelMedium = style(FontWeight.SemiBold, 12f, 16f, 0.4),
        labelSmall = style(FontWeight.Medium, 12f, 16f, 0.5)
    )
}

/**
 * Calculates logarithmic elevation luminosity for OLED dark mode surfaces.
 */
fun Color.withElevationLuminosity(elevation: androidx.compose.ui.unit.Dp, isDark: Boolean): Color {
    if (!isDark || elevation <= 0.dp) return this
    val alpha = ((4.5f * kotlin.math.ln(elevation.value + 1f)) + 2f) / 100f
    return Color.White.copy(alpha = alpha).compositeOver(this)
}
