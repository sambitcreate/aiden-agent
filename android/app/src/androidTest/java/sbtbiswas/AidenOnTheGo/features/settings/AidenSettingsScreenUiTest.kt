package sbtbiswas.AidenOnTheGo.features.settings

import android.content.Context
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.graphics.toPixelMap
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.state.ToggleableState
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsNotSelected
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollToNode
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import sbtbiswas.AidenOnTheGo.config.AidenAppearanceConfig
import sbtbiswas.AidenOnTheGo.config.AidenAppearanceMode
import sbtbiswas.AidenOnTheGo.config.AidenThemePresetID
import sbtbiswas.AidenOnTheGo.config.AidenVoiceInputStore
import sbtbiswas.AidenOnTheGo.models.AidenMemorySettings
import sbtbiswas.AidenOnTheGo.models.AidenReadAloudStatus
import sbtbiswas.AidenOnTheGo.navigation.AidenSettingsPage
import sbtbiswas.AidenOnTheGo.persistence.AidenSettingsCache
import sbtbiswas.AidenOnTheGo.persistence.AidenSettingsProvider
import sbtbiswas.AidenOnTheGo.persistence.AidenSettingsSnapshot
import sbtbiswas.AidenOnTheGo.ui.theme.AidenTheme
import java.io.File
import java.util.UUID

@RunWith(AndroidJUnit4::class)
class AidenSettingsScreenUiTest {
    @get:Rule
    val compose = createComposeRule()

    private val context = ApplicationProvider.getApplicationContext<Context>()
    private val root = File(context.cacheDir, "settings-ui-${UUID.randomUUID()}")
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main)

    private fun hasRole(role: Role) = SemanticsMatcher.expectValue(SemanticsProperties.Role, role)
    private val isLoading = SemanticsMatcher.expectValue(SemanticsProperties.StateDescription, "Loading")
    private val memorySwitch get() = compose.onNode(hasText("Remember across chats") and hasRole(Role.Switch))
    private val memoryNavigationRow get() = compose.onNode(hasText("Memory") and hasRole(Role.Button))

    @After
    fun tearDown() {
        scope.cancel()
        root.deleteRecursively()
    }

    private fun showSettings(
        store: AidenSettingsStore,
        onNavigate: (AidenSettingsPage) -> Unit = {}
    ) {
        compose.setContent {
            AidenTheme {
                AidenSettingsScreen(
                    store = store,
                    voiceInputStore = AidenVoiceInputStore(context),
                    connectedDesktopName = "Studio",
                    onNavigate = onNavigate,
                    onOpenInstallations = {},
                    onNavigateBack = {}
                )
            }
        }
    }

    @Test
    fun memoryTogglesFromTheWholeRowAndRollsBackWhenTheDesktopRefuses() {
        val remote = FakeSettingsRemote().apply {
            memoryGate = CompletableDeferred()
            rejectMemoryUpdates = true
        }
        val transport = object : AidenMemorySettingsTransport {
            override suspend fun memorySettings() = remote.memorySettings()
            override suspend fun updateMemorySettings(revision: String, enabled: Boolean) =
                remote.updateMemorySettings(revision, enabled)
        }
        val controller = AidenMemorySettingsController(saveScope = scope)
        compose.setContent {
            LaunchedEffect(controller) {
                controller.load("mac", transport)
            }
            AidenTheme {
                AidenMemorySettingsScreen(
                    controller = controller,
                    onNavigateBack = {}
                )
            }
        }
        compose.waitUntil(5_000) { controller.state.value.settings != null }
        memorySwitch.assert(SemanticsMatcher.expectValue(SemanticsProperties.ToggleableState, ToggleableState.On))

        // Tap the label, not the switch: the whole row is the control.
        compose.onNodeWithText("Remember across chats").performClick()

        memorySwitch.assert(SemanticsMatcher.expectValue(SemanticsProperties.ToggleableState, ToggleableState.Off))
        compose.runOnIdle { remote.memoryGate!!.complete(Unit) }
        compose.waitUntil(5_000) { !controller.state.value.isSaving }

        memorySwitch.assert(SemanticsMatcher.expectValue(SemanticsProperties.ToggleableState, ToggleableState.On))
        compose.onNodeWithText("Couldn't change memory. Your previous setting is restored.").assertIsDisplayed()
        compose.runOnIdle { assertEquals(listOf(false), remote.memoryUpdates) }
    }

    @Test
    fun cachedSettingsRenderWithoutPlaceholdersWhileTheDesktopIsSlow() {
        AidenSettingsCache(root).store(
            AidenSettingsSnapshot(
                instanceId = "mac",
                providers = listOf(AidenSettingsProvider("openai", "OpenAI", 3), AidenSettingsProvider("local", "Local", 1)),
                memory = AidenMemorySettings(enabled = false, revision = "r1"),
                readAloud = AidenReadAloudStatus(enabled = true, ready = true, settingsRevision = "t1")
            )
        )
        val store = AidenSettingsStore(AidenSettingsCache(root), scope).apply {
            bind("mac", FakeSettingsRemote(hangReads = true))
        }
        val navigated = mutableListOf<AidenSettingsPage>()
        showSettings(store, onNavigate = navigated::add)

        compose.onNodeWithText("2 connected", substring = true).assertIsDisplayed()
        memoryNavigationRow
            .assertIsDisplayed()
            .assert(hasText("Use memory · Off"))
        memoryNavigationRow.performClick()
        compose.runOnIdle { assertEquals(listOf(AidenSettingsPage.MEMORY), navigated) }
        compose.onNodeWithTag(AidenSettingsListTag)
            .performScrollToNode(hasText("Ready on your desktop", substring = true))
        compose.onNodeWithText("Ready on your desktop", substring = true).assertIsDisplayed()
        compose.onAllNodes(isLoading, useUnmergedTree = true).assertCountEquals(0)
    }

    @Test
    fun aFirstLoadWithNothingCachedShowsPlaceholdersInsteadOfAFakeMemoryState() {
        val store = AidenSettingsStore(AidenSettingsCache(root), scope).apply {
            bind("mac", FakeSettingsRemote(hangReads = true))
        }
        val navigated = mutableListOf<AidenSettingsPage>()
        showSettings(store, onNavigate = navigated::add)

        memoryNavigationRow
            .assertIsDisplayed()
            .assert(isLoading)
        compose.onNodeWithText("Use memory", substring = true).assertDoesNotExist()
        compose.onAllNodes(hasRole(Role.Switch)).assertCountEquals(0)
        memoryNavigationRow.performClick()
        compose.runOnIdle { assertEquals(listOf(AidenSettingsPage.MEMORY), navigated) }
    }

    @Test
    fun themeTilesAreSingleRadioChoicesNamedByTheirTheme() {
        var selected by mutableStateOf(AidenThemePresetID.AIDEN)
        compose.setContent {
            AidenTheme {
                AidenThemeTileGrid(
                    selected = selected,
                    onSelect = { selected = it },
                    presets = listOf(AidenThemePresetID.AIDEN, AidenThemePresetID.BERRY, AidenThemePresetID.MOSS)
                )
            }
        }
        val berry = compose.onNode(hasContentDescription("Berry") and hasRole(Role.RadioButton))
        berry.assertIsNotSelected()
        compose.onNode(hasContentDescription("Aiden") and hasRole(Role.RadioButton)).assertIsSelected()

        berry.performClick()

        berry.assertIsSelected()
        compose.onNode(hasContentDescription("Aiden") and hasRole(Role.RadioButton)).assertIsNotSelected()
        // The preview's label is part of the tile's name, not a second stop for TalkBack.
        compose.onAllNodesWithText("Berry").assertCountEquals(0)
    }

    @Test
    fun themeTilesPreviewTheLookTheModeGivesEveryTheme() {
        // Every theme has a light and a dark look; its tile shows the one the mode gives it,
        // so Graphite, Dusk and Midnight read light in Light and the rest read dark in Dark.
        var mode by mutableStateOf(AidenAppearanceMode.DARK)
        val presets = AidenThemePresetID.entries.filterNot { it.isDynamic }
        compose.setContent {
            AidenTheme(config = AidenAppearanceConfig(mode = mode)) {
                AidenThemeTileGrid(selected = AidenThemePresetID.PAPER, onSelect = {}, presets = presets)
            }
        }
        fun drawnLuminance(preset: AidenThemePresetID): Float {
            val image = compose.onNode(hasContentDescription(preset.title) and hasRole(Role.RadioButton)).captureToImage()
            // Inside the preview's top-left, clear of its rounded corner, the "Aa" and the check badge.
            return image.toPixelMap()[image.width / 5, image.height / 8].luminance()
        }

        for (preset in presets) {
            assertTrue("${preset.title} should preview dark in Dark", drawnLuminance(preset) < 0.1f)
        }
        mode = AidenAppearanceMode.LIGHT
        compose.waitForIdle()
        for (preset in presets) {
            assertTrue("${preset.title} should preview light in Light", drawnLuminance(preset) > 0.5f)
        }
    }
}
