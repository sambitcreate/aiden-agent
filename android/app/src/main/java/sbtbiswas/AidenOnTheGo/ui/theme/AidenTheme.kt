package sbtbiswas.AidenOnTheGo.ui.theme

import android.app.Activity
import android.os.Build
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.material3.LocalContentColor
import androidx.compose.runtime.ReadOnlyComposable
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.compositeOver
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.text.PlatformTextStyle
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.style.LineHeightStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.view.WindowCompat
import sbtbiswas.AidenOnTheGo.config.*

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

/** Motion and intensity for the calm ambient wash at the top of the theme surface. */
internal object AidenAmbientBackdropMotion {
    const val PERIOD_MILLIS = 6_000
    const val MIN_GLOW = 0.62f
    const val TOP_ALPHA = 0.11f
    const val MID_ALPHA = 0.05f
    const val HEIGHT_SHARE = 0.30f

    /**
     * Caps the ambient wash opacity so primary and secondary text retain WCAG AA
     * contrast (>= 4.5:1) over both the canvas and raised surfaces on every preset.
     */
    fun contrastSafeTopAlpha(palette: AidenPalette): Float {
        val grounds = listOf(palette.canvas, palette.raised)
        val inks = listOf(palette.foreground, palette.secondary)
        val maxSteps = (TOP_ALPHA * 100f).toInt().coerceAtLeast(0)
        for (step in maxSteps downTo 1) {
            val alpha = step / 100f
            val passes = grounds.all { ground ->
                val washed = AidenPalette.mixColor(ground, palette.activity, alpha)
                inks.all { ink ->
                    val baseline = AidenPalette.contrastRatio(ink, ground)
                    val target = minOf(AidenPalette.SolidFillMinimumContrast, baseline)
                    AidenPalette.contrastRatio(ink, washed) >= target
                }
            }
            if (passes) return alpha
        }
        return 0f
    }
}

/**
 * A soft, top-edge ambient wash in the palette's live-work hue. It is off when
 * Appearance → Ambient background is off, and holds still under Reduce Motion.
 * Animation reads occur strictly inside the draw phase so idle frames never recompose.
 */
@Composable
fun AidenAmbientBackdrop(modifier: Modifier = Modifier) {
    val config = LocalAidenAppearanceConfig.current
    if (!config.auroraEnabled) return
    val palette = LocalAidenPalette.current
    val topAlpha = remember(palette) { AidenAmbientBackdropMotion.contrastSafeTopAlpha(palette) }
    if (topAlpha <= 0f) return
    val midAlpha = topAlpha * (AidenAmbientBackdropMotion.MID_ALPHA / AidenAmbientBackdropMotion.TOP_ALPHA)
    val reduceMotion = aidenReduceMotion()
    val glowState = if (reduceMotion) {
        null
    } else {
        rememberInfiniteTransition(label = "aiden_ambient_backdrop").animateFloat(
            initialValue = AidenAmbientBackdropMotion.MIN_GLOW,
            targetValue = 1f,
            animationSpec = infiniteRepeatable(
                animation = tween(
                    durationMillis = AidenAmbientBackdropMotion.PERIOD_MILLIS,
                    easing = FastOutSlowInEasing
                ),
                repeatMode = RepeatMode.Reverse
            ),
            label = "aiden_ambient_backdrop_glow"
        )
    }
    Box(
        modifier = modifier.drawBehind {
            val washHeight = size.height * AidenAmbientBackdropMotion.HEIGHT_SHARE
            if (washHeight <= 0f || size.width <= 0f) return@drawBehind
            val glow = glowState?.value ?: 1f
            drawRect(
                brush = Brush.verticalGradient(
                    colors = listOf(
                        palette.activity.copy(alpha = topAlpha * glow),
                        palette.activity.copy(alpha = midAlpha * glow),
                        Color.Transparent
                    ),
                    startY = 0f,
                    endY = washHeight
                ),
                topLeft = Offset.Zero,
                size = Size(size.width, washHeight)
            )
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
