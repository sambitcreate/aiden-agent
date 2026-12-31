package sbtbiswas.AidenOnTheGo

import androidx.compose.ui.graphics.Color
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import sbtbiswas.AidenOnTheGo.config.AidenPalette
import sbtbiswas.AidenOnTheGo.config.AidenThemeCatalog
import sbtbiswas.AidenOnTheGo.config.AidenThemePresetID
import sbtbiswas.AidenOnTheGo.features.remote.AidenAddComputerLayout
import sbtbiswas.AidenOnTheGo.features.remote.AidenPairingCamera
import sbtbiswas.AidenOnTheGo.features.remote.AidenPairingCaption
import sbtbiswas.AidenOnTheGo.features.remote.aidenPairingActionColors
import sbtbiswas.AidenOnTheGo.features.remote.compactPairingAddress
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineFinish
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineKind
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachinePixelArt

class AidenPairingUiModelTest {
    private fun layout(
        camera: AidenPairingCamera = AidenPairingCamera.SCANNING,
        isPairing: Boolean = false,
        opened: Boolean = false,
        pickedNearby: Boolean = false,
        typed: Boolean = false,
        entryError: Boolean = false,
        pairingFailed: Boolean = false
    ): AidenAddComputerLayout = AidenAddComputerLayout.resolve(
        camera = camera,
        isPairing = isPairing,
        openedManualEntry = opened,
        pickedNearby = pickedNearby,
        hasTypedEntry = typed,
        hasEntryError = entryError,
        pairingFailed = pairingFailed
    )

    @Test
    fun addComputerOpensOnTheCameraWithManualFieldsFolded() {
        val fresh = layout(camera = AidenPairingCamera.SCANNING)
        assertTrue(fresh.viewfinderScans)
        assertEquals(AidenPairingCaption.POINT_AT_CODE, fresh.caption)
        assertFalse(fresh.showsManualEntry)
        assertFalse(fresh.offersCameraSettings)

        val warming = layout(camera = AidenPairingCamera.STARTING)
        assertFalse("no sweep before the first frame", warming.viewfinderScans)
        assertEquals(AidenPairingCaption.POINT_AT_CODE, warming.caption)
        assertFalse(warming.showsManualEntry)
    }

    @Test
    fun unusableCameraSaysWhyAndKeepsManualEntryOneTapAway() {
        val denied = layout(camera = AidenPairingCamera.DENIED)
        assertFalse(denied.viewfinderScans)
        assertEquals(AidenPairingCaption.CAMERA_OFF, denied.caption)
        assertTrue(denied.offersCameraSettings)
        assertFalse(denied.showsManualEntry)

        val missing = layout(camera = AidenPairingCamera.UNAVAILABLE)
        assertEquals(AidenPairingCaption.NO_CAMERA, missing.caption)
        assertFalse("Settings cannot give a device a camera", missing.offersCameraSettings)
    }

    @Test
    fun pairingStopsTheSweepAndSaysItIsConnecting() {
        val pairing = layout(camera = AidenPairingCamera.SCANNING, isPairing = true)
        assertFalse(pairing.viewfinderScans)
        assertEquals(AidenPairingCaption.CONNECTING, pairing.caption)

        val pairingWithoutCamera = layout(camera = AidenPairingCamera.DENIED, isPairing = true)
        assertEquals(AidenPairingCaption.CONNECTING, pairingWithoutCamera.caption)
        assertFalse(pairingWithoutCamera.offersCameraSettings)
    }

    @Test
    fun manualFieldsOpenWhenAskedForOrWhenTheyHoldSomethingToSee() {
        assertTrue(layout(opened = true).showsManualEntry)
        assertTrue("Use fills the address and moves to the code", layout(pickedNearby = true).showsManualEntry)
        assertTrue("typed text is never folded away", layout(typed = true).showsManualEntry)
        assertTrue("a refused field shows why", layout(entryError = true).showsManualEntry)
        assertTrue("a failed attempt shows why beside the fields", layout(pairingFailed = true).showsManualEntry)
    }

    @Test
    fun failedScanKeepsLookingForAnotherCode() {
        val failed = layout(camera = AidenPairingCamera.SCANNING, pairingFailed = true)
        assertTrue(failed.viewfinderScans)
        assertEquals(AidenPairingCaption.POINT_AT_CODE, failed.caption)
    }

    @Test
    fun pairingActionUsesReadableAccentAndMutedColorsInEveryTheme() {
        val presets = AidenThemePresetID.entries.filterNot { it.isDynamic }
        for (preset in presets) {
            for (dark in listOf(false, true)) {
                val palette = AidenThemeCatalog.palette(preset, dark)
                val label = "$preset dark=$dark"

                val enabled = aidenPairingActionColors(palette, active = true)
                assertEquals("$label enabled container", palette.accentFill.fill, enabled.container)
                assertEquals("$label enabled content", palette.accentFill.content, enabled.content)
                assertTrue(
                    "$label enabled contrast",
                    AidenPalette.contrastRatio(enabled.container, enabled.content) >= AidenPalette.SolidFillMinimumContrast
                )

                val disabled = aidenPairingActionColors(palette, active = false)
                assertEquals("$label disabled container", palette.foreground.copy(alpha = 0.14f), disabled.container)
                assertEquals("$label disabled content", palette.secondary, disabled.content)
                assertNotEquals("$label disabled fill must not match enabled", enabled.container, disabled.container)
                val mutedSurface = composite(disabled.container, palette.raised)
                assertTrue(
                    "$label disabled content must stay readable on its muted fill",
                    AidenPalette.contrastRatio(disabled.content, mutedSurface) >= 3f
                )
                assertTrue(
                    "$label disabled fill must read against the page",
                    AidenPalette.contrastRatio(mutedSurface, palette.raised) >= 1.1f
                )
            }
        }
    }

    @Test
    fun machinePixelArtGridsAreWellFormedAndCentered() {
        val allowed = setOf('o', 'k', 'b', 'a', 's', 'h', 'p', 'w', 'l', '.')
        for (kind in AidenMachineKind.entries) {
            val grid = AidenMachinePixelArt.rows(kind)
            assertEquals("$kind rows", AidenMachinePixelArt.gridSize, grid.size)
            grid.forEach { line ->
                assertEquals("$kind row width", AidenMachinePixelArt.gridSize, line.length)
                assertTrue("$kind characters", line.all { it in allowed })
            }
            val runs = AidenMachinePixelArt.runs(kind, AidenMachineFinish.BLUE)
            assertTrue("$kind runs", runs.isNotEmpty())
            runs.forEach { run ->
                assertTrue("$kind row ${run.row}", run.row in 0 until AidenMachinePixelArt.gridSize)
                assertTrue("$kind column ${run.column}", run.column >= 0)
                assertTrue("$kind run length", run.length > 0)
                assertTrue("$kind run end", run.column + run.length <= AidenMachinePixelArt.gridSize)
            }
        }

        val macBook = AidenMachinePixelArt.runs(AidenMachineKind.MACBOOK, AidenMachineFinish.BLUE)
        assertEquals(2, macBook.minOf { it.row })
        assertEquals(13, macBook.maxOf { it.row })
        assertEquals(0, macBook.minOf { it.column })
        assertEquals(15, macBook.maxOf { it.column + it.length - 1 })
    }

    @Test
    fun machineFinishColorsAndLegacyLookupsMatchTheIOSPalette() {
        assertEquals(11, AidenMachineFinish.entries.size)
        assertEquals(7, AidenMachineKind.entries.size)
        assertEquals(AidenMachineKind.MACBOOK, AidenMachineKind.fromStored("laptopcomputer"))
        assertEquals(AidenMachineKind.LINUX_WORKSTATION, AidenMachineKind.fromStored("server.rack"))
        assertEquals(AidenMachineFinish.SPACE_BLACK, AidenMachineFinish.fromStored("slate"))
        assertEquals(AidenMachineFinish.SILVER, AidenMachineFinish.fromStored("unknown"))

        val silver = AidenMachineFinish.SILVER
        assertEquals(silver.tones.ink, AidenMachinePixelArt.rgb('o', silver))
        assertEquals(silver.tones.body, AidenMachinePixelArt.rgb('b', silver))
        assertEquals(0xF5F5F3, AidenMachinePixelArt.rgb('w', silver))
        assertNull(AidenMachinePixelArt.rgb('.', silver))
    }

    @Test
    fun nearbyAddressCompactsAndMachineNamesInferKinds() {
        assertEquals("studio.local:8765", compactPairingAddress("https://studio.local:8765/api/aiden/v1"))
        assertEquals("studio.local:8765", compactPairingAddress("studio.local:8765"))
        assertEquals(AidenMachineKind.MACBOOK, AidenMachineKind.inferredFromDisplayName("M5 Max"))
        assertEquals(AidenMachineKind.MAC_STUDIO, AidenMachineKind.inferredFromDisplayName("Studio Mac"))
        assertEquals(AidenMachineKind.MAC_MINI, AidenMachineKind.inferredFromDisplayName("Home Mini"))
        assertEquals(AidenMachineKind.LINUX_DESKTOP, AidenMachineKind.inferredFromDisplayName("Linux Box"))
    }

    private fun composite(overlay: Color, background: Color): Color {
        val alpha = overlay.alpha
        return Color(
            red = overlay.red * alpha + background.red * (1f - alpha),
            green = overlay.green * alpha + background.green * (1f - alpha),
            blue = overlay.blue * alpha + background.blue * (1f - alpha),
            alpha = 1f
        )
    }
}
