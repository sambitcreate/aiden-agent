package sbtbiswas.AidenOnTheGo

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toArgb
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import sbtbiswas.AidenOnTheGo.config.AidenAppearanceConfig
import sbtbiswas.AidenOnTheGo.config.AidenAppearanceStore
import sbtbiswas.AidenOnTheGo.config.AidenPalette
import sbtbiswas.AidenOnTheGo.config.AidenThemeCatalog
import sbtbiswas.AidenOnTheGo.config.AidenThemePresetID
import sbtbiswas.AidenOnTheGo.features.remote.AidenCameraAccess
import sbtbiswas.AidenOnTheGo.features.remote.AidenPairingCamera
import sbtbiswas.AidenOnTheGo.features.remote.aidenPairingCameraState
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenDiffLineKind
import sbtbiswas.AidenOnTheGo.features.workspaces.aidenDiffDisplayLine
import java.util.Locale
import kotlin.math.floor
import kotlin.math.pow

/**
 * Every fixed theme preset must match iOS `AidenAppearance.swift` hex-for-hex, and every
 * derived status text token must clear WCAG AA (4.5:1) on the canvas, the raised surface
 * and a 12% status chip tint over each. Contrast here is measured with an independent
 * WCAG 2.x implementation on 8-bit sRGB, not the palette's own helpers.
 */
class AidenAppearanceParityTest {
    @get:Rule
    val tempFolder = TemporaryFolder()

    private data class ExpectedPalette(
        val canvas: String,
        val sidebar: String,
        val raised: String,
        val foreground: String,
        val secondary: String,
        val accent: String,
        val success: String,
        val warning: String,
        val danger: String,
        val activity: String
    )

    private val defaultLightActivity = "#006AD6"
    private val defaultDarkActivity = "#3E97F6"

    private fun light(
        canvas: String,
        sidebar: String,
        raised: String,
        foreground: String,
        secondary: String,
        accent: String,
        success: String,
        warning: String,
        danger: String,
        activity: String = defaultLightActivity
    ) = ExpectedPalette(canvas, sidebar, raised, foreground, secondary, accent, success, warning, danger, activity)

    private fun dark(
        canvas: String,
        sidebar: String,
        raised: String,
        foreground: String,
        secondary: String,
        accent: String,
        success: String,
        warning: String,
        danger: String,
        activity: String = defaultDarkActivity
    ) = ExpectedPalette(canvas, sidebar, raised, foreground, secondary, accent, success, warning, danger, activity)

    private val expectedPalettes: Map<AidenThemePresetID, Pair<ExpectedPalette, ExpectedPalette>> = mapOf(
        AidenThemePresetID.AIDEN to Pair(
            light(
                canvas = "#F6F7F9", sidebar = "#EEF0F3", raised = "#FFFFFF",
                foreground = "#3D3F41", secondary = "#6B7280", accent = "#1F2228",
                success = "#30D158", warning = "#FF9F0A", danger = "#FF453A"
            ),
            dark(
                canvas = "#181B21", sidebar = "#20242C", raised = "#292E37",
                foreground = "#D1D4DA", secondary = "#9AA3AE", accent = "#E4E7EC",
                success = "#32D17A", warning = "#FFB020", danger = "#FF5E57"
            )
        ),
        AidenThemePresetID.SLATE to Pair(
            light(
                canvas = "#F2F5F9", sidebar = "#E6EBF2", raised = "#FFFFFF",
                foreground = "#3A434E", secondary = "#637083", accent = "#087581",
                success = "#2DB67D", warning = "#E0A72E", danger = "#E24D5B"
            ),
            dark(
                canvas = "#181E26", sidebar = "#202833", raised = "#29323E",
                foreground = "#D1D6DE", secondary = "#94A3BB", accent = "#21A9BE",
                success = "#35C08A", warning = "#D4A72C", danger = "#F87171"
            )
        ),
        AidenThemePresetID.BERRY to Pair(
            light(
                canvas = "#FBF4F7", sidebar = "#F1E8EE", raised = "#FFFFFF",
                foreground = "#443F4A", secondary = "#6E6470", accent = "#B42C70",
                success = "#22C7A8", warning = "#E3A23C", danger = "#E24C5A"
            ),
            dark(
                canvas = "#1D1822", sidebar = "#251D2B", raised = "#2E2435",
                foreground = "#D5CFD6", secondary = "#A39AA6", accent = "#E8629F",
                success = "#32D1B2", warning = "#D9A441", danger = "#F0717A"
            )
        ),
        AidenThemePresetID.MOSS to Pair(
            light(
                canvas = "#F3F6F4", sidebar = "#E7ECE8", raised = "#FFFFFF",
                foreground = "#3F4943", secondary = "#65736B", accent = "#157862",
                success = "#3DBF7D", warning = "#D4A22A", danger = "#E05353"
            ),
            dark(
                canvas = "#18201C", sidebar = "#202A25", raised = "#29342E",
                foreground = "#D1D6D3", secondary = "#95A39B", accent = "#42B596",
                success = "#47D18C", warning = "#D9B43A", danger = "#EB6B6B"
            )
        ),
        AidenThemePresetID.PAPER to Pair(
            light(
                canvas = "#FBFBFA", sidebar = "#F5F4F1", raised = "#FFFFFF",
                foreground = "#373329", secondary = "#5A554A", accent = "#7E5E2A",
                success = "#3DBF7D", warning = "#D4A22A", danger = "#E05353"
            ),
            dark(
                canvas = "#242016", sidebar = "#2F2B21", raised = "#413D33",
                foreground = "#F5F4F1", secondary = "#B0AB9F", accent = "#C9A97C",
                success = "#47D18C", warning = "#D9B43A", danger = "#EB6B6B"
            )
        ),
        AidenThemePresetID.CALM to Pair(
            light(
                canvas = "#F5F4F1", sidebar = "#EAE7E1", raised = "#FBFBFA",
                foreground = "#373329", secondary = "#5A554A", accent = "#7E5B2C",
                success = "#3DBF7D", warning = "#D4A22A", danger = "#E05353"
            ),
            dark(
                canvas = "#2F2B21", sidebar = "#242016", raised = "#413D33",
                foreground = "#F5F4F1", secondary = "#B0AB9F", accent = "#D9A86C",
                success = "#47D18C", warning = "#D9B43A", danger = "#EB6B6B"
            )
        ),
        AidenThemePresetID.GRAPHITE to Pair(
            light(
                canvas = "#F4F4F5", sidebar = "#E9E9EB", raised = "#FFFFFF",
                foreground = "#38383B", secondary = "#64646A", accent = "#52525B",
                success = "#30D158", warning = "#FF9F0A", danger = "#FF453A"
            ),
            dark(
                canvas = "#151517", sidebar = "#1D1D20", raised = "#26262A",
                foreground = "#D4D4D8", secondary = "#9C9CA3", accent = "#A1A1AA",
                success = "#32D17A", warning = "#FFB020", danger = "#FF5E57"
            )
        ),
        AidenThemePresetID.DUSK to Pair(
            light(
                canvas = "#EEF4F3", sidebar = "#E2EBEA", raised = "#FFFFFF",
                foreground = "#37423F", secondary = "#5F6E6A", accent = "#0F766E",
                success = "#2DB67D", warning = "#E0A72E", danger = "#E24D5B"
            ),
            dark(
                canvas = "#12201F", sidebar = "#18292A", raised = "#213335",
                foreground = "#CFE0DD", secondary = "#93ABA6", accent = "#2DD4BF",
                success = "#35C08A", warning = "#D4A72C", danger = "#F87171"
            )
        ),
        AidenThemePresetID.MIDNIGHT to Pair(
            light(
                canvas = "#EFF2F8", sidebar = "#E3E8F2", raised = "#FFFFFF",
                foreground = "#38405A", secondary = "#5F6880", accent = "#3B5BA9",
                success = "#30D158", warning = "#FF9F0A", danger = "#FF453A"
            ),
            dark(
                canvas = "#141826", sidebar = "#1B2133", raised = "#262D42",
                foreground = "#D2D8E6", secondary = "#94A0BC", accent = "#7FA0F0",
                success = "#32D17A", warning = "#FFB020", danger = "#FF5E57"
            )
        ),
        AidenThemePresetID.MONOCHROME to Pair(
            light(
                canvas = "#FFFFFF", sidebar = "#F5F5F5", raised = "#FFFFFF",
                foreground = "#000000", secondary = "#525252", accent = "#000000",
                success = "#00906C", warning = "#B58A00", danger = "#D70022",
                activity = "#525252"
            ),
            dark(
                canvas = "#0A0A0A", sidebar = "#141414", raised = "#1F1F1F",
                foreground = "#FFFFFF", secondary = "#A3A3A3", accent = "#FFFFFF",
                success = "#2FBF8F", warning = "#FFD60A", danger = "#FF4D5E",
                activity = "#A3A3A3"
            )
        )
    )

    @Test
    fun allTenPresetsMatchTheIosPaletteHexForHex() {
        val fixed = AidenThemePresetID.entries.filterNot { it.isDynamic }
        assertEquals(10, fixed.size)
        assertEquals(expectedPalettes.keys, fixed.toSet())

        for ((preset, pair) in expectedPalettes) {
            for ((isDark, expected) in listOf(false to pair.first, true to pair.second)) {
                val actual = AidenThemeCatalog.palette(preset, isDark)
                val label = "$preset ${if (isDark) "dark" else "light"}"
                assertEquals("$label canvas", expected.canvas, actual.canvasHex)
                assertEquals("$label sidebar", expected.sidebar, actual.sidebarHex)
                assertEquals("$label raised", expected.raised, actual.raisedHex)
                assertEquals("$label foreground", expected.foreground, actual.foregroundHex)
                assertEquals("$label secondary", expected.secondary, actual.secondaryHex)
                assertEquals("$label accent", expected.accent, actual.accentHex)
                assertEquals("$label success", expected.success, actual.successHex)
                assertEquals("$label warning", expected.warning, actual.warningHex)
                assertEquals("$label danger", expected.danger, actual.dangerHex)
                assertEquals("$label activity", expected.activity, actual.activityHex)
            }
        }
    }

    @Test
    fun statusTextTokensClearWcagAaOnCanvasRaisedAndTintedChips() {
        for (preset in expectedPalettes.keys) {
            for (isDark in listOf(false, true)) {
                val palette = AidenThemeCatalog.palette(preset, isDark)
                val scheme = if (isDark) "dark" else "light"
                val statuses = listOf(
                    "success" to (palette.successHex to palette.successTextHex),
                    "warning" to (palette.warningHex to palette.warningTextHex),
                    "danger" to (palette.dangerHex to palette.dangerTextHex),
                    "accent" to (palette.accentHex to palette.accentTextHex)
                )
                for ((role, pair) in statuses) {
                    val (rawHex, textHex) = pair
                    val grounds = listOf(
                        palette.canvasHex,
                        palette.raisedHex,
                        mixHex(palette.canvasHex, rawHex, 0.12),
                        mixHex(palette.raisedHex, rawHex, 0.12)
                    )
                    for (ground in grounds) {
                        val ratio = contrastRatio(textHex, ground)
                        assertTrue(
                            "$preset $scheme $role text $textHex on $ground was $ratio",
                            ratio >= 4.5
                        )
                    }
                    // The token only moves on the 1% trajectory toward black/white, and stops
                    // at the first step that passes, so it never drifts from the iOS rule.
                    if (textHex != rawHex) {
                        val target = if (relativeLuminance(palette.canvasHex) > 0.179) "#000000" else "#FFFFFF"
                        val base = mixHex(rawHex, rawHex, 0.0)
                        val trajectory = (1..100).map { mixHex(base, target, it / 100.0) }
                        val index = trajectory.indexOf(textHex)
                        assertTrue("$preset $scheme $role ${textHex} is not on the 1% trajectory", index >= 0)
                        if (index > 0) {
                            val previous = trajectory[index - 1]
                            assertTrue(
                                "$preset $scheme $role could have stopped at $previous",
                                grounds.any { contrastRatio(previous, it) < 4.5 }
                            )
                        }
                    }
                }
            }
        }
    }

    @Test
    fun switchTrackScrimFocusRingAndActivityTokensFollowTheIosRules() {
        for ((preset, pair) in expectedPalettes) {
            for ((isDark, expected) in listOf(false to pair.first, true to pair.second)) {
                val palette = AidenThemeCatalog.palette(preset, isDark)
                val label = "$preset ${if (isDark) "dark" else "light"}"
                val thumbContrast = contrastRatio(expected.accent, "#FFFFFF")
                val expectedSwitch = if (thumbContrast >= 1.5) expected.accent else expected.success
                assertEquals("$label switch on-track", expectedSwitch, palette.switchOnTrackHex)
                assertEquals("$label switch color", colorHex(palette.switchOnTrack), expectedSwitch)
                assertEquals("$label activity color", colorHex(palette.activity), expected.activity)
                assertEquals("$label focus ring", palette.foreground, palette.focusRing)
                assertEquals(Color.Black.copy(alpha = 0.32f), palette.scrim)
            }
        }

        val aidenDark = AidenThemeCatalog.palette(AidenThemePresetID.AIDEN, true)
        assertEquals(aidenDark.successHex, aidenDark.switchOnTrackHex)
        val monochromeDark = AidenThemeCatalog.palette(AidenThemePresetID.MONOCHROME, true)
        assertEquals(monochromeDark.successHex, monochromeDark.switchOnTrackHex)
        val aidenLight = AidenThemeCatalog.palette(AidenThemePresetID.AIDEN, false)
        assertEquals(aidenLight.accentHex, aidenLight.switchOnTrackHex)
        assertEquals("#006AD6", aidenLight.activityHex)
        assertEquals("#3E97F6", aidenDark.activityHex)
    }

    @Test
    fun contrastBaselinesFollowIosPerSchemeWhileTheSliderStaysCenteredAt50() {
        val light = AidenThemeCatalog.palette(AidenThemePresetID.AIDEN, false)
        val dark = AidenThemeCatalog.palette(AidenThemePresetID.AIDEN, true)
        assertEquals(45, light.defaultContrastBaseline)
        assertEquals(60, dark.defaultContrastBaseline)
        assertEquals(light, light.applyingContrast(45, baseline = light.defaultContrastBaseline))
        assertEquals(dark, dark.applyingContrast(60, baseline = dark.defaultContrastBaseline))
        assertEquals(50, AidenAppearanceConfig().contrast)
    }

    @Test
    fun diffMarkerPreferenceKeepsOrDropsLineMarkers() {
        val added = "+val added = 1"
        val removed = "-val removed = 1"
        val context = " unchanged"
        val hunk = "@@ -1,2 +1,3 @@"
        assertEquals(added, aidenDiffDisplayLine(added, AidenDiffLineKind.ADDITION, symbols = true))
        assertEquals("val added = 1", aidenDiffDisplayLine(added, AidenDiffLineKind.ADDITION, symbols = false))
        assertEquals(removed, aidenDiffDisplayLine(removed, AidenDiffLineKind.DELETION, symbols = true))
        assertEquals("val removed = 1", aidenDiffDisplayLine(removed, AidenDiffLineKind.DELETION, symbols = false))
        assertEquals(context, aidenDiffDisplayLine(context, AidenDiffLineKind.CONTEXT, symbols = true))
        assertEquals("unchanged", aidenDiffDisplayLine(context, AidenDiffLineKind.CONTEXT, symbols = false))
        assertEquals(hunk, aidenDiffDisplayLine(hunk, AidenDiffLineKind.HUNK, symbols = false))
    }

    @Test
    fun pairingCameraStateFollowsHardwareAndPermission() {
        assertEquals(
            AidenPairingCamera.UNAVAILABLE,
            aidenPairingCameraState(hasCamera = false, access = AidenCameraAccess.REQUESTABLE)
        )
        assertEquals(
            AidenPairingCamera.SCANNING,
            aidenPairingCameraState(hasCamera = true, access = AidenCameraAccess.GRANTED)
        )
        assertEquals(
            AidenPairingCamera.DENIED,
            aidenPairingCameraState(hasCamera = true, access = AidenCameraAccess.REQUESTABLE)
        )
        assertEquals(
            AidenPairingCamera.DENIED,
            aidenPairingCameraState(hasCamera = true, access = AidenCameraAccess.BLOCKED)
        )
    }

    @Test
    fun appearanceConfigDefaultsAndStoreSettersPersist() {
        val defaults = AidenAppearanceConfig()
        assertEquals(50, defaults.contrast)
        assertTrue(defaults.hapticsEnabled)
        assertTrue(defaults.auroraEnabled)
        assertEquals(false, defaults.diffMarkersSymbols)

        val storageDir = tempFolder.newFolder("appearance")
        val store = AidenAppearanceStore(storageDir)
        store.updateContrast(73)
        store.updateHapticsEnabled(false)
        store.updateAuroraEnabled(false)
        store.updateDiffMarkersSymbols(true)

        val saved = store.config.value
        assertEquals(73, saved.contrast)
        assertEquals(false, saved.hapticsEnabled)
        assertEquals(false, saved.auroraEnabled)
        assertEquals(true, saved.diffMarkersSymbols)

        val reloaded = AidenAppearanceStore(storageDir).config.value
        assertEquals(73, reloaded.contrast)
        assertEquals(false, reloaded.hapticsEnabled)
        assertEquals(false, reloaded.auroraEnabled)
        assertEquals(true, reloaded.diffMarkersSymbols)

        store.updateContrast(150)
        assertEquals(100, store.config.value.contrast)
        store.updateContrast(-5)
        assertEquals(0, store.config.value.contrast)
    }

    private fun colorHex(color: Color): String {
        val argb = color.toArgb()
        return String.format(Locale.US, "#%02X%02X%02X", (argb shr 16) and 0xFF, (argb shr 8) and 0xFF, argb and 0xFF)
    }

    // --- Independent WCAG 2.x and sRGB helpers ---

    private fun rgb(hex: String): List<Int> {
        val clean = hex.removePrefix("#")
        val value = clean.toLong(16)
        return listOf(((value shr 16) and 0xFF).toInt(), ((value shr 8) and 0xFF).toInt(), (value and 0xFF).toInt())
    }

    private fun relativeLuminance(hex: String): Double {
        val channels = rgb(hex).map { value ->
            val c = value / 255.0
            if (c <= 0.04045) c / 12.92 else ((c + 0.055) / 1.055).pow(2.4)
        }
        return 0.2126 * channels[0] + 0.7152 * channels[1] + 0.0722 * channels[2]
    }

    private fun contrastRatio(first: String, second: String): Double {
        val a = relativeLuminance(first)
        val b = relativeLuminance(second)
        return (maxOf(a, b) + 0.05) / (minOf(a, b) + 0.05)
    }

    private fun mixHex(from: String, to: String, amount: Double): String {
        val a = rgb(from)
        val b = rgb(to)
        val weight = amount.coerceIn(0.0, 1.0)
        val channels = a.zip(b).map { (x, y) ->
            floor(x + (y - x) * weight + 0.5).toInt().coerceIn(0, 255)
        }
        return String.format(Locale.US, "#%02X%02X%02X", channels[0], channels[1], channels[2])
    }
}
