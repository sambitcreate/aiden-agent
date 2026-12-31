package sbtbiswas.AidenOnTheGo

import androidx.compose.ui.graphics.compositeOver
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import sbtbiswas.AidenOnTheGo.config.AidenPalette
import sbtbiswas.AidenOnTheGo.config.AidenThemeCatalog
import sbtbiswas.AidenOnTheGo.config.AidenThemePresetID
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotStatusTone
import sbtbiswas.AidenOnTheGo.features.bots.aidenBotStatusChipColors
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenKeepAwakeState
import sbtbiswas.AidenOnTheGo.features.workspaces.aidenKeepAwakeChipColors
import sbtbiswas.AidenOnTheGo.models.AidenKeepAwakeStatus

class AidenChipContrastTest {
    @Test
    fun keepAwakeAndBotStatusChipsMeetFourPointFiveContrastAcrossAllPresets() {
        val keepAwakeStates = listOf(
            "loading" to AidenKeepAwakeState(isLoading = true),
            "off" to AidenKeepAwakeState(
                status = AidenKeepAwakeStatus(revision = "1", supported = true, enabled = false, active = false)
            ),
            "enabled" to AidenKeepAwakeState(
                status = AidenKeepAwakeStatus(revision = "2", supported = true, enabled = true, active = false)
            ),
            "active" to AidenKeepAwakeState(
                status = AidenKeepAwakeStatus(revision = "3", supported = true, enabled = true, active = true)
            )
        )

        for (preset in AidenThemePresetID.entries.filterNot { it.isDynamic }) {
            for (dark in listOf(false, true)) {
                val palette = AidenThemeCatalog.palette(preset, dark)
                val themeLabel = "$preset/${if (dark) "dark" else "light"}"

                // Neutral Bot status chip uses high-contrast foreground ink on sidebar fill.
                val neutralBotChip = aidenBotStatusChipColors(palette, AidenBotStatusTone.NEUTRAL)
                assertEquals(palette.foreground, neutralBotChip.ink)
                val neutralBotRatio = AidenPalette.contrastRatio(neutralBotChip.ink, neutralBotChip.fill)
                assertTrue(
                    "Bot neutral chip contrast on $themeLabel was $neutralBotRatio (< 4.5)",
                    neutralBotRatio >= 4.5f
                )

                for (tone in AidenBotStatusTone.entries) {
                    val chip = aidenBotStatusChipColors(palette, tone)
                    val grounds = if (tone == AidenBotStatusTone.NEUTRAL) {
                        listOf("sidebar" to chip.fill)
                    } else {
                        listOf(
                            "canvas" to chip.fill.compositeOver(palette.canvas),
                            "raised" to chip.fill.compositeOver(palette.raised)
                        )
                    }
                    for ((groundName, ground) in grounds) {
                        val ratio = AidenPalette.contrastRatio(chip.ink, ground)
                        assertTrue(
                            "Bot $tone chip contrast on $themeLabel/$groundName was $ratio (< 4.5)",
                            ratio >= 4.5f
                        )
                    }
                }

                for ((stateName, state) in keepAwakeStates) {
                    val chip = aidenKeepAwakeChipColors(palette, state)
                    if (state.isOn != true && !state.isHoldingAwake) {
                        assertEquals(palette.foreground, chip.label)
                    }
                    for ((groundName, ground) in listOf(
                        "canvas" to chip.container.compositeOver(palette.canvas),
                        "raised" to chip.container.compositeOver(palette.raised)
                    )) {
                        val ratio = AidenPalette.contrastRatio(chip.label, ground)
                        assertTrue(
                            "Keep-awake $stateName chip contrast on $themeLabel/$groundName was $ratio (< 4.5)",
                            ratio >= 4.5f
                        )
                    }
                }
            }
        }
    }
}
