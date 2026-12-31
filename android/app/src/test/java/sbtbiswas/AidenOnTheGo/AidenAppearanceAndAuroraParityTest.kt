package sbtbiswas.AidenOnTheGo

import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import sbtbiswas.AidenOnTheGo.config.AidenAppearanceConfig
import sbtbiswas.AidenOnTheGo.config.AidenAppearanceStore
import sbtbiswas.AidenOnTheGo.config.AidenAuroraLevel
import sbtbiswas.AidenOnTheGo.config.AidenPalette
import sbtbiswas.AidenOnTheGo.config.AidenThemeCatalog
import sbtbiswas.AidenOnTheGo.config.AidenThemePresetID
import sbtbiswas.AidenOnTheGo.features.settings.aidenReadAloudFooter
import sbtbiswas.AidenOnTheGo.features.settings.filterApprovalRulePickerOptions
import sbtbiswas.AidenOnTheGo.features.settings.formatInstalledVersion
import sbtbiswas.AidenOnTheGo.models.AidenApprovalRulePickerOption
import sbtbiswas.AidenOnTheGo.notifications.AidenNotificationPreferences
import sbtbiswas.AidenOnTheGo.notifications.AidenNotificationPreferencesStore
import sbtbiswas.AidenOnTheGo.notifications.AidenRemoteLiveNotificationManager
import sbtbiswas.AidenOnTheGo.notifications.AgentRunActivityStatus
import sbtbiswas.AidenOnTheGo.ui.theme.AidenAmbientActivity
import sbtbiswas.AidenOnTheGo.ui.theme.AidenAmbientBackdropMotion
import sbtbiswas.AidenOnTheGo.ui.theme.AidenAmbientGate
import sbtbiswas.AidenOnTheGo.ui.theme.AidenAuroraRendering
import sbtbiswas.AidenOnTheGo.ui.theme.AidenAuroraTone
import sbtbiswas.AidenOnTheGo.ui.theme.aidenSkeletonShouldAnimate
import java.io.File

class AidenAppearanceAndAuroraParityTest {
    @get:Rule
    val tempFolder = TemporaryFolder()

    // --- Aurora config, derived auroraEnabled, legacy migration, and home greeting ---

    @Test
    fun appearanceConfigDefaultsAndAuroraLevelSyncWithLegacyFlag() {
        val defaults = AidenAppearanceConfig()
        assertEquals(AidenAuroraLevel.SUBTLE, defaults.auroraLevel)
        assertTrue(defaults.auroraEnabled)
        assertTrue(defaults.auroraFollowsActivity)
        assertEquals("", defaults.homeGreetingName)

        assertFalse(AidenAppearanceConfig(auroraLevel = AidenAuroraLevel.OFF).auroraEnabled)
        assertTrue(AidenAppearanceConfig(auroraLevel = AidenAuroraLevel.VIVID).auroraEnabled)

        val dir = tempFolder.newFolder("aurora-store")
        val store = AidenAppearanceStore(dir)
        store.updateAuroraLevel(AidenAuroraLevel.VIVID)
        store.updateAuroraFollowsActivity(false)
        store.updateHomeGreetingName("  Sambit Biswas  ")

        assertEquals(AidenAuroraLevel.VIVID, store.config.value.auroraLevel)
        assertTrue(store.config.value.auroraEnabled)
        assertFalse(store.config.value.auroraFollowsActivity)
        assertEquals("Sambit Biswas", store.config.value.homeGreetingName)

        // Turning legacy auroraEnabled on preserves VIVID; turning off moves to OFF.
        store.updateAuroraEnabled(true)
        assertEquals(AidenAuroraLevel.VIVID, store.config.value.auroraLevel)
        store.updateAuroraEnabled(false)
        assertEquals(AidenAuroraLevel.OFF, store.config.value.auroraLevel)
        assertFalse(store.config.value.auroraEnabled)

        // Turning legacy auroraEnabled back on from OFF restores SUBTLE.
        store.updateAuroraEnabled(true)
        assertEquals(AidenAuroraLevel.SUBTLE, store.config.value.auroraLevel)

        val reloaded = AidenAppearanceStore(dir).config.value
        assertEquals(AidenAuroraLevel.SUBTLE, reloaded.auroraLevel)
        assertFalse(reloaded.auroraFollowsActivity)
        assertEquals("Sambit Biswas", reloaded.homeGreetingName)
    }

    @Test
    fun legacyAppearanceJsonWithAuroraEnabledFalseMigratesToOff() {
        val dir = tempFolder.newFolder("aurora-migration")
        File(dir, "appearance_config.json").writeText(
            """{"mode":"DARK","preset":"SLATE","contrast":65,"auroraEnabled":false}""",
            Charsets.UTF_8
        )

        val loaded = AidenAppearanceStore(dir).config.value
        assertEquals(AidenAuroraLevel.OFF, loaded.auroraLevel)
        assertFalse(loaded.auroraEnabled)
        assertTrue(loaded.auroraFollowsActivity)
        assertEquals(65, loaded.contrast)
    }

    @Test
    fun homeGreetingNameTrimsWhitespaceAndCapsAtFortyCharacters() {
        val longName = "   " + "A".repeat(60) + "   "
        val normalized = AidenAppearanceConfig.normalizeHomeGreetingName(longName)
        assertEquals(AidenAppearanceConfig.HOME_GREETING_NAME_MAX_LENGTH, normalized.length)
        assertEquals("A".repeat(40), normalized)

        val dir = tempFolder.newFolder("greeting-cap")
        val store = AidenAppearanceStore(dir)
        store.updateHomeGreetingName(longName)
        assertEquals("A".repeat(40), store.config.value.homeGreetingName)
        assertEquals("A".repeat(40), AidenAppearanceStore(dir).config.value.homeGreetingName)
    }

    // --- Aurora rendering gate, activity resolution, and WCAG contrast caps ---

    @Test
    fun ambientGateHidesInOffOrPowerSaveAndFreezesUnderReduceMotionOrTalkBack() {
        assertEquals(
            AidenAuroraRendering.HIDDEN,
            AidenAmbientGate(AidenAuroraLevel.OFF, powerSaveMode = false, reduceMotion = false, talkBackEnabled = false).rendering
        )
        assertEquals(
            AidenAuroraRendering.HIDDEN,
            AidenAmbientGate(AidenAuroraLevel.VIVID, powerSaveMode = true, reduceMotion = false, talkBackEnabled = false).rendering
        )

        val reduced = AidenAmbientGate(AidenAuroraLevel.SUBTLE, powerSaveMode = false, reduceMotion = true, talkBackEnabled = false)
        assertEquals(AidenAuroraRendering.STILL, reduced.rendering)
        assertEquals(AidenAmbientGate.STILL_DIMMING, reduced.stillScale, 0.0001f)

        val talkBack = AidenAmbientGate(AidenAuroraLevel.VIVID, powerSaveMode = false, reduceMotion = false, talkBackEnabled = true)
        assertEquals(AidenAuroraRendering.STILL, talkBack.rendering)
        assertEquals(AidenAmbientGate.STILL_DIMMING, talkBack.stillScale, 0.0001f)

        val animated = AidenAmbientGate(AidenAuroraLevel.SUBTLE, powerSaveMode = false, reduceMotion = false, talkBackEnabled = false)
        assertEquals(AidenAuroraRendering.ANIMATED, animated.rendering)
        assertEquals(1f, animated.stillScale, 0.0001f)
    }

    @Test
    fun resolveActivityRespectsFollowsActivityWhileKeepingListeningResponsive() {
        for (activity in AidenAmbientActivity.entries) {
            assertEquals(activity, AidenAmbientBackdropMotion.resolveActivity(activity, followsActivity = true))
        }
        assertEquals(AidenAmbientActivity.IDLE, AidenAmbientBackdropMotion.resolveActivity(AidenAmbientActivity.WORKING, followsActivity = false))
        assertEquals(AidenAmbientActivity.IDLE, AidenAmbientBackdropMotion.resolveActivity(AidenAmbientActivity.NEEDS_YOU, followsActivity = false))
        assertEquals(AidenAmbientActivity.IDLE, AidenAmbientBackdropMotion.resolveActivity(AidenAmbientActivity.FINISHED, followsActivity = false))
        assertEquals(AidenAmbientActivity.LISTENING, AidenAmbientBackdropMotion.resolveActivity(AidenAmbientActivity.LISTENING, followsActivity = false))
    }

    @Test
    fun contrastSafeOpacityCapsMaintainWcagContrastForEveryPresetAndActivity() {
        val fixedPresets = AidenThemePresetID.entries.filterNot { it.isDynamic }
        for (preset in fixedPresets) {
            for (isDark in listOf(false, true)) {
                val palette = AidenThemeCatalog.palette(preset, isDark)
                val off = AidenAmbientBackdropMotion.maximumOpacity(AidenAuroraLevel.OFF, palette)
                val subtle = AidenAmbientBackdropMotion.maximumOpacity(AidenAuroraLevel.SUBTLE, palette)
                val vivid = AidenAmbientBackdropMotion.maximumOpacity(AidenAuroraLevel.VIVID, palette)
                val label = "$preset ${if (isDark) "dark" else "light"}"

                assertEquals("$label off", 0f, off, 0.0001f)
                assertTrue("$label subtle ($subtle) must be positive", subtle > 0f)
                assertTrue("$label vivid ($vivid) must exceed subtle ($subtle)", vivid > subtle)
                assertTrue("$label vivid ($vivid) must not exceed 0.60", vivid <= 0.60f + 0.0001f)

                for (activity in AidenAmbientActivity.entries) {
                    val (centre, lighter, darker) = AidenAuroraTone.of(activity).drawnHexes(palette)
                    for (shade in listOf(centre, lighter, darker)) {
                        for (ground in listOf(palette.canvasHex, palette.raisedHex)) {
                            val washed = AidenPalette.mixHex(ground, shade, vivid.toDouble())
                            val fgContrast = AidenPalette.contrastRatio(palette.foregroundHex, washed)
                            val secContrast = AidenPalette.contrastRatio(palette.secondaryHex, washed)
                            assertTrue(
                                "$label $activity primary contrast was $fgContrast over $washed",
                                fgContrast >= AidenAmbientBackdropMotion.MINIMUM_FOREGROUND_CONTRAST
                            )
                            assertTrue(
                                "$label $activity secondary contrast was $secContrast over $washed",
                                secContrast >= AidenAmbientBackdropMotion.MINIMUM_SECONDARY_CONTRAST
                            )
                        }
                    }
                }
            }
        }
    }

    // --- Skeleton battery saver freeze ---

    @Test
    fun skeletonFreezesUnderPowerSaveModeOrReduceMotion() {
        assertTrue(aidenSkeletonShouldAnimate(animate = true, reduceMotion = false, powerSaveMode = false))
        assertFalse(aidenSkeletonShouldAnimate(animate = true, reduceMotion = false, powerSaveMode = true))
        assertFalse(aidenSkeletonShouldAnimate(animate = true, reduceMotion = true, powerSaveMode = false))
        assertFalse(aidenSkeletonShouldAnimate(animate = false, reduceMotion = false, powerSaveMode = false))
    }

    // --- Granular notification preferences & monochrome live icon ---

    @Test
    fun notificationPreferencesPreserveLegacyJsonAndGateFailedRunsGranularly() {
        val defaults = AidenNotificationPreferences()
        assertTrue(defaults.runFailedEnabled)
        assertTrue(defaults.showMessageText)
        assertFalse(defaults.replyTextOnLockScreen)
        assertTrue(defaults.quietInOpenChat)

        // Turning off only runFailedEnabled blocks FAILED while allowing COMPLETE.
        val noFailed = AidenNotificationPreferences(runFailedEnabled = false)
        assertFalse(noFailed.allows(AgentRunActivityStatus.FAILED))
        assertTrue(noFailed.allows(AgentRunActivityStatus.COMPLETE))
        assertTrue(noFailed.allows(AgentRunActivityStatus.CANCELLED))

        // Turning off only finishedRunsEnabled still allows FAILED when runFailedEnabled is on.
        val noFinished = AidenNotificationPreferences(finishedRunsEnabled = false, runFailedEnabled = true)
        assertTrue(noFinished.allows(AgentRunActivityStatus.FAILED))
        assertFalse(noFinished.allows(AgentRunActivityStatus.COMPLETE))
        assertFalse(noFinished.allows(AgentRunActivityStatus.CANCELLED))

        // Legacy JSON missing the new fields decodes cleanly with privacy-safe defaults.
        val dir = tempFolder.newFolder("notif-legacy")
        File(dir, AidenNotificationPreferencesStore.FILE_NAME).writeText(
            """{"hideSensitiveOnLockScreen":false,"approvalsAndQuestionsEnabled":true,"finishedRunsEnabled":true,"botRoutinesEnabled":false,"liveUpdatesEnabled":true}""",
            Charsets.UTF_8
        )
        runBlocking {
            val store = AidenNotificationPreferencesStore(dir)
            store.awaitLoaded()
            val loaded = store.preferences.value
            assertFalse(loaded.hideSensitiveOnLockScreen)
            assertFalse(loaded.botRoutinesEnabled)
            assertTrue(loaded.runFailedEnabled)
            assertTrue(loaded.showMessageText)
            assertFalse(loaded.replyTextOnLockScreen)
            assertTrue(loaded.quietInOpenChat)

            store.update {
                it.copy(
                    runFailedEnabled = false,
                    showMessageText = false,
                    replyTextOnLockScreen = true,
                    quietInOpenChat = false
                )
            }
            store.flush()
            store.close()
        }

        runBlocking {
            val reloaded = AidenNotificationPreferencesStore(dir)
            reloaded.awaitLoaded()
            val value = reloaded.preferences.value
            assertFalse(value.runFailedEnabled)
            assertFalse(value.showMessageText)
            assertTrue(value.replyTextOnLockScreen)
            assertFalse(value.quietInOpenChat)
            reloaded.close()
        }
    }

    @Test
    fun liveNotificationUsesMonochromeSmallIconAndPreservesBigTextFallbackOnApi36() {
        assertEquals(R.drawable.ic_stat_aiden, AidenRemoteLiveNotificationManager.SMALL_ICON_RES)

        // API 36+ uses ProgressStyle for ongoing runs without expanded text.
        assertTrue(
            AidenRemoteLiveNotificationManager.shouldUseProgressStyle36(
                sdkInt = 36,
                ongoing = true,
                hasExpandedText = false
            )
        )
        // API 36+ falls back to BigTextStyle when expanded excerpt text is present.
        assertFalse(
            AidenRemoteLiveNotificationManager.shouldUseProgressStyle36(
                sdkInt = 36,
                ongoing = true,
                hasExpandedText = true
            )
        )
        // Completed runs and API < 36 always use BigTextStyle.
        assertFalse(
            AidenRemoteLiveNotificationManager.shouldUseProgressStyle36(
                sdkInt = 36,
                ongoing = false,
                hasExpandedText = false
            )
        )
        assertFalse(
            AidenRemoteLiveNotificationManager.shouldUseProgressStyle36(
                sdkInt = 35,
                ongoing = true,
                hasExpandedText = false
            )
        )
    }

    // --- Approval picker search, About version, and Read Aloud footer ---

    @Test
    fun approvalRulePickerFilterMatchesLabelDescriptionAndGroupCaseInsensitively() {
        fun option(group: String, label: String, description: String? = null) = AidenApprovalRulePickerOption(
            group = group,
            label = label,
            description = description,
            target = JsonObject(mapOf("id" to JsonPrimitive(label)))
        )

        val all = listOf(
            option("Tools", "Shell command", "Runs bash commands"),
            option("Tools", "Write file", "Edits project files"),
            option("Apps", "GitHub", "Pull requests and issues")
        )

        assertEquals(all, filterApprovalRulePickerOptions(all, "   "))
        assertEquals(listOf(all[0]), filterApprovalRulePickerOptions(all, "BASH"))
        assertEquals(listOf(all[2]), filterApprovalRulePickerOptions(all, "git"))
        assertEquals(listOf(all[0], all[1]), filterApprovalRulePickerOptions(all, "tools"))
        assertTrue(filterApprovalRulePickerOptions(all, "nonexistent").isEmpty())
    }

    @Test
    fun formatInstalledVersionCombinesVersionNameAndCode() {
        assertEquals("0.1.0 (1000)", formatInstalledVersion("0.1.0", 1000L))
        assertEquals("1.4", formatInstalledVersion("1.4", null))
        assertEquals("47", formatInstalledVersion("47", 47L))
        assertEquals("47", formatInstalledVersion("", 47L))
        assertNull(formatInstalledVersion(null, null))
        assertNull(formatInstalledVersion("  ", 0L))
    }

    @Test
    fun readAloudFooterSwitchesBetweenBillingDisclosureAndSetupGuidance() {
        val ready = aidenReadAloudFooter(
            ready = true,
            readyCopy = "Tap to check again. Sends to Google.",
            setupCopyTemplate = "Tap to check again. %1\$s Kept for session."
        )
        assertEquals("Tap to check again. Sends to Google.", ready)

        val setup = aidenReadAloudFooter(
            ready = false,
            readyCopy = "Tap to check again. Sends to Google.",
            setupCopyTemplate = "Tap to check again. %1\$s Kept for session.",
            setupGuidance = "Enable on Mac."
        )
        assertEquals("Tap to check again. Enable on Mac. Kept for session.", setup)
    }
}
