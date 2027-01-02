package sbtbiswas.AidenOnTheGo

import androidx.lifecycle.ViewModelStore
import androidx.lifecycle.viewModelScope
import java.io.File
import java.time.Instant
import java.util.concurrent.Executors
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.test.setMain
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeout
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import okhttp3.mockwebserver.Dispatcher
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.RecordedRequest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import sbtbiswas.AidenOnTheGo.auth.InMemoryAidenSecureStore
import sbtbiswas.AidenOnTheGo.features.chat.AidenAgentSliderChatSnapshot
import sbtbiswas.AidenOnTheGo.features.chat.AidenAgentSliderController
import sbtbiswas.AidenOnTheGo.features.chat.AidenAgentSliderHostSnapshot
import sbtbiswas.AidenOnTheGo.features.chat.AidenAgentSliderLoadError
import sbtbiswas.AidenOnTheGo.features.chat.AidenAgentSliderPreferenceTransport
import sbtbiswas.AidenOnTheGo.features.chat.AidenAgentSliderSaveError
import sbtbiswas.AidenOnTheGo.features.chat.AidenAgentSliderTransport
import sbtbiswas.AidenOnTheGo.features.chat.AidenChatViewModel
import sbtbiswas.AidenOnTheGo.features.remote.AidenRemoteCoordinator
import sbtbiswas.AidenOnTheGo.models.AidenAgentSlider
import sbtbiswas.AidenOnTheGo.models.AidenAgentSliderAvailability
import sbtbiswas.AidenOnTheGo.models.AidenAgentSliderDrag
import sbtbiswas.AidenOnTheGo.models.AidenAgentSliderPosition
import sbtbiswas.AidenOnTheGo.models.AidenAgentSliderPresentationState
import sbtbiswas.AidenOnTheGo.models.AidenAgentSliderPreference
import sbtbiswas.AidenOnTheGo.models.AidenAgentSliderResolver
import sbtbiswas.AidenOnTheGo.models.AidenAgentSliderRowValue
import sbtbiswas.AidenOnTheGo.models.AidenAgentSliderState
import sbtbiswas.AidenOnTheGo.models.AidenAgentSliderStop
import sbtbiswas.AidenOnTheGo.models.AidenAgentSliderStrings
import sbtbiswas.AidenOnTheGo.models.AidenAgentSliderValidation
import sbtbiswas.AidenOnTheGo.models.AidenChat
import sbtbiswas.AidenOnTheGo.models.AidenChatMessage
import sbtbiswas.AidenOnTheGo.models.AidenChatModelSelection
import sbtbiswas.AidenOnTheGo.models.AidenChatRole
import sbtbiswas.AidenOnTheGo.models.AidenModel
import sbtbiswas.AidenOnTheGo.models.AidenModelCatalog
import sbtbiswas.AidenOnTheGo.models.AidenPairingExchange
import sbtbiswas.AidenOnTheGo.models.AidenProvider
import sbtbiswas.AidenOnTheGo.models.AidenServer
import sbtbiswas.AidenOnTheGo.models.aidenAgentSliderRowValue
import sbtbiswas.AidenOnTheGo.persistence.AidenChatCache
import sbtbiswas.AidenOnTheGo.persistence.AidenChatDraftStore
import sbtbiswas.AidenOnTheGo.persistence.AidenInstallationStore
import sbtbiswas.AidenOnTheGo.persistence.AidenModelPreferenceStore
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability

@OptIn(ExperimentalCoroutinesApi::class)
class AidenAgentSliderTest {
    @get:Rule
    val tempFolder = TemporaryFolder()

    private val small = AidenModel(
        id = "small",
        label = "Small",
        thinkingLevels = listOf("low", "medium", "high"),
        defaultThinkingLevel = "medium"
    )
    private val large = AidenModel(
        id = "large",
        label = "Large",
        thinkingLevels = listOf("low", "high"),
        defaultThinkingLevel = "high"
    )
    private val acme = AidenProvider(id = "acme", label = "Acme", models = listOf(small, large))
    private val other = AidenProvider(
        id = "other",
        label = "Other Provider",
        models = listOf(AidenModel(id = "other-model", label = "Other Model", thinkingLevels = listOf("low", "high")))
    )

    private fun readyStop(
        id: String,
        label: String,
        providerId: String = "acme",
        modelId: String = "small",
        thinkingLevel: String? = null,
        providerLabel: String? = null,
        modelLabel: String? = null
    ) = AidenAgentSliderStop(
        id = id,
        label = label,
        providerId = providerId,
        modelId = modelId,
        thinkingLevel = thinkingLevel,
        availability = AidenAgentSliderAvailability.READY,
        providerLabel = providerLabel,
        modelLabel = modelLabel
    )

    private fun unavailableStop(
        id: String,
        label: String,
        availability: AidenAgentSliderAvailability,
        providerLabel: String? = null,
        modelLabel: String? = null
    ) = AidenAgentSliderStop(
        id = id,
        label = label,
        availability = availability,
        providerLabel = providerLabel,
        modelLabel = modelLabel
    )

    private val slider = AidenAgentSlider(
        stops = listOf(
            readyStop("fast", "Fast", thinkingLevel = "low"),
            unavailableStop("off", "Off", AidenAgentSliderAvailability.UNASSIGNED),
            readyStop("mid", "Mid", thinkingLevel = "medium"),
            readyStop("big", "Big", modelId = "large")
        ),
        homeStopId = "mid"
    )

    private fun catalog(
        defaults: Map<String, String> = mapOf("providerId" to "acme", "modelId" to "small"),
        slider: AidenAgentSlider? = this.slider
    ) = AidenModelCatalog(providers = listOf(acme, other), defaults = defaults, agentSlider = slider)

    private fun selection(providerId: String? = "acme", modelId: String? = "small", level: String? = "medium") =
        AidenChatModelSelection(providerId, modelId, level)

    private fun state(
        providerId: String? = "acme",
        modelId: String? = "small",
        level: String? = "medium",
        chosenStopId: String? = null
    ) = AidenAgentSliderState(
        slider = slider,
        catalog = catalog(),
        selection = selection(providerId, modelId, level),
        chosenStopId = chosenStopId
    )

    private fun chat(
        providerId: String? = null,
        modelId: String? = null,
        thinkingLevel: String? = null,
        messages: List<AidenChatMessage> = emptyList(),
        botId: String? = null
    ): AidenChat {
        return AidenChat(
            id = "chat-1",
            workspaceId = "workspace-1",
            botId = botId,
            title = "Chat",
            providerId = providerId,
            modelId = modelId,
            messages = messages,
            createdAt = Instant.EPOCH,
            updatedAt = Instant.EPOCH,
            revision = "r1",
            thinkingLevel = thinkingLevel
        )
    }

    private fun message(id: String = "m-1") = AidenChatMessage(
        id = id,
        role = AidenChatRole.ASSISTANT,
        text = "Hi",
        createdAt = Instant.EPOCH
    )

    // MARK: - Resolver

    @Test
    fun viewsCarryTheMacDisplayNamesAndReasonsWithoutIds() {
        val richSlider = AidenAgentSlider(
            stops = listOf(
                readyStop("fast", "Fast", thinkingLevel = "low"),
                readyStop("mid", "Mid", thinkingLevel = "medium", providerLabel = "Mac Acme", modelLabel = "Mac Small"),
                unavailableStop(
                    "signin",
                    "Research",
                    AidenAgentSliderAvailability.NOT_SIGNED_IN,
                    providerLabel = "Other Provider",
                    modelLabel = "Other Model"
                ),
                unavailableStop("computer", "Agentic", AidenAgentSliderAvailability.COMPUTER_ONLY),
                unavailableStop("unassigned", "Choose", AidenAgentSliderAvailability.UNASSIGNED),
                unavailableStop(
                    "hidden",
                    "Hidden",
                    AidenAgentSliderAvailability.HIDDEN,
                    providerLabel = "Other Provider",
                    modelLabel = "Other Model"
                )
            ),
            homeStopId = "mid"
        )
        val views = AidenAgentSliderResolver.views(richSlider, catalog(slider = richSlider))
        assertEquals(listOf(true, true, false, false, false, false), views.map { it.isAvailable })
        assertEquals("Small", views[0].modelLabel)
        assertEquals("Low", views[0].effortLabel)
        assertEquals("Small · Low", views[0].detail)
        // Catalog labels outrank the Mac's carried display names when both exist.
        assertEquals("Small · Medium", views[1].detail)
        assertEquals("Sign in to Other Provider on your computer", views[2].detail)
        assertEquals("Only on your computer", views[3].detail)
        assertEquals("Choose a model on your computer", views[4].detail)
        assertEquals("Hidden in Settings on your computer", views[5].detail)
        assertNull(views[2].turnSelection)
        assertEquals(selection("acme", "small", "low"), views[0].turnSelection)
        assertFalse(views.any { it.detail.contains("acme") || it.detail.contains("small") })

        // A missing provider and a missing model say so explicitly.
        val broken = AidenAgentSlider(
            stops = listOf(
                readyStop("ok", "OK", thinkingLevel = "low"),
                unavailableStop("nomodel", "No Model", AidenAgentSliderAvailability.MODEL_MISSING, providerLabel = "Acme"),
                unavailableStop("noprovider", "No Provider", AidenAgentSliderAvailability.PROVIDER_MISSING),
                unavailableStop("unknown", "Newer", AidenAgentSliderAvailability.UNKNOWN)
            ),
            homeStopId = "ok"
        )
        val brokenViews = AidenAgentSliderResolver.views(broken, catalog(slider = broken))
        assertEquals("Its model isn't on your computer", brokenViews[1].detail)
        assertEquals("Its provider was removed on your computer", brokenViews[2].detail)
        assertEquals("Update Aiden to use this stop", brokenViews[3].detail)
    }

    @Test
    fun readyStopWhoseModelThePhoneCantSeeCantRunAndNeverShowsAnId() {
        val hiddenModelSlider = AidenAgentSlider(
            stops = listOf(
                readyStop("a", "A", thinkingLevel = "low"),
                readyStop("b", "B", modelId = "secret"),
                readyStop("c", "C", providerId = "elsewhere", modelId = "x")
            ),
            homeStopId = "a"
        )
        val views = AidenAgentSliderResolver.views(hiddenModelSlider, catalog(slider = hiddenModelSlider))
        assertEquals(listOf(true, false, false), views.map { it.isAvailable })
        assertEquals("A model on your computer", views[1].modelLabel)
        assertEquals("Its model isn't on your computer", views[1].detail)
        assertNull(views[1].turnSelection)
        assertEquals(selection("acme", "small", "low"), views[0].turnSelection)
    }

    @Test
    fun homeIndexFindsTheHomeStop() {
        assertEquals(2, AidenAgentSliderResolver.homeStopIndex(slider))
        val firstHome = slider.copy(stops = slider.stops.take(3), homeStopId = "fast")
        assertEquals(0, AidenAgentSliderResolver.homeStopIndex(firstHome))
    }

    @Test
    fun activeStopRequiresExactProviderModelAndLevelWithChosenStopPrecedence() {
        assertEquals(AidenAgentSliderPosition.onStop(2), state("acme", "small", "medium").position)
        assertEquals(0, state("acme", "small", "low").position.stopIndex)
        assertEquals(AidenAgentSliderPosition.custom(2), state("acme", "small", "high").position)
        assertEquals(3, state("acme", "large", null).position.stopIndex)
        assertNull("the model default is not the stop's nil", state("acme", "large", "high").position.stopIndex)
        assertNull(state("acme", "small", null).position.stopIndex)
        assertNull(state(null, null, null).position.stopIndex)

        val duplicate = AidenAgentSlider(
            stops = listOf(
                readyStop("a", "A", thinkingLevel = "low"),
                readyStop("b", "B", thinkingLevel = "medium"),
                readyStop("c", "C", thinkingLevel = "low")
            ),
            homeStopId = "a"
        )
        val low = selection("acme", "small", "low")
        val onC = AidenAgentSliderState(duplicate, catalog(slider = duplicate), low, chosenStopId = "c")
        assertEquals(AidenAgentSliderPosition.onStop(2), onC.position)
        assertTrue(onC.canResetToHome)
        assertNull(AidenAgentSliderResolver.step(onC.views, onC.position, 1))
        assertEquals(1, AidenAgentSliderResolver.step(onC.views, onC.position, -1))

        val unchosen = AidenAgentSliderState(duplicate, catalog(slider = duplicate), low)
        assertEquals("a", unchosen.currentStop?.id)
        assertFalse(unchosen.canResetToHome)
        val movedOff = AidenAgentSliderState(
            duplicate,
            catalog(slider = duplicate),
            selection("acme", "small", "medium"),
            chosenStopId = "c"
        )
        assertEquals("b", movedOff.currentStop?.id)
    }

    @Test
    fun stepsSkipUnavailableStopsAndCustomStartsAtHome() {
        val views = state().views
        fun step(stop: Int?, thumb: Int, direction: Int): Int? =
            AidenAgentSliderResolver.step(
                views,
                AidenAgentSliderPosition(stop, thumb),
                direction
            )
        assertEquals(2, step(0, 0, 1))
        assertEquals(3, step(2, 2, 1))
        assertEquals(0, step(2, 2, -1))
        assertNull(step(3, 3, 1))
        assertNull(step(0, 0, -1))
        assertEquals(3, step(null, 2, 1))
        assertEquals(0, step(null, 2, -1))

        val fallbackSlider = AidenAgentSlider(
            stops = listOf(
                unavailableStop("a", "A", AidenAgentSliderAvailability.UNASSIGNED),
                readyStop("b", "B", thinkingLevel = "low"),
                unavailableStop("c", "C", AidenAgentSliderAvailability.HIDDEN)
            ),
            homeStopId = "b"
        )
        val fallbackViews = AidenAgentSliderResolver.views(fallbackSlider, catalog(slider = fallbackSlider))
        val custom = AidenAgentSliderPosition.custom(1)
        assertEquals(1, AidenAgentSliderResolver.step(fallbackViews, custom, -1))
        assertEquals(1, AidenAgentSliderResolver.step(fallbackViews, custom, 1))
        assertNull(AidenAgentSliderResolver.step(fallbackViews, AidenAgentSliderPosition.onStop(1), 1))
    }

    @Test
    fun noRunnableStopIsCustomAndResetNeedsARunnableHomeOffHome() {
        val stuckSlider = AidenAgentSlider(
            stops = listOf(
                unavailableStop("a", "A", AidenAgentSliderAvailability.PROVIDER_MISSING),
                unavailableStop("b", "B", AidenAgentSliderAvailability.NOT_SIGNED_IN),
                unavailableStop("c", "C", AidenAgentSliderAvailability.UNASSIGNED)
            ),
            homeStopId = "b"
        )
        val stuck = AidenAgentSliderState(
            stuckSlider,
            catalog(slider = stuckSlider),
            selection("acme", "small", "low")
        )
        assertTrue(stuck.position.isCustom)
        assertFalse(stuck.canResetToHome)
        assertFalse(state("acme", "small", "medium").canResetToHome)
        assertTrue(state("acme", "small", "low").canResetToHome)
        assertTrue(state("acme", "small", "high").canResetToHome)
    }

    @Test
    fun valueTextNamesTheStopOrCustomWithTheModelAndEffort() {
        val onStop = state("acme", "small", "low")
        assertEquals(
            "Fast, Small, Low",
            AidenAgentSliderResolver.valueText(onStop.views, onStop.position, "ignored")
        )
        val onBig = state("acme", "large", null)
        assertEquals(
            "Big, Large",
            AidenAgentSliderResolver.valueText(onBig.views, onBig.position, "ignored")
        )
        val custom = state("acme", "small", "high")
        assertEquals(
            "Custom: Small · High",
            AidenAgentSliderResolver.valueText(custom.views, custom.position, "Small · High")
        )
    }

    @Test
    fun localizedStringsReachDisplayNamesAndReasons() {
        val localized = AidenAgentSliderStrings(
            customLabel = "Personnalisé",
            chooseModel = "Choisissez un modèle",
            effortLow = "Faible",
            detailSeparator = " | "
        )
        val views = AidenAgentSliderResolver.views(slider, catalog(), localized)
        assertEquals("Small | Faible", views[0].detail)
        assertEquals("Choisissez un modèle", views[1].reasonText)
        assertEquals("Faible", AidenAgentSliderResolver.effortLabel("low", localized))
    }

    // MARK: - Validation and drag

    @Test
    fun validationMatchesTheDesktopLabelAndStopRules() {
        assertTrue(AidenAgentSliderValidation.isValidStopId("stop_abc-123"))
        assertFalse(AidenAgentSliderValidation.isValidStopId(""))
        assertFalse(AidenAgentSliderValidation.isValidStopId("bad space"))
        assertFalse(AidenAgentSliderValidation.isValidStopId("a".repeat(65)))
        assertTrue(AidenAgentSliderValidation.isValidLabel("Balanced"))
        assertTrue(AidenAgentSliderValidation.isValidLabel("a".repeat(24)))
        assertFalse(AidenAgentSliderValidation.isValidLabel(" a"))
        assertFalse(AidenAgentSliderValidation.isValidLabel("a".repeat(25)))
        assertFalse(AidenAgentSliderValidation.isValidLabel("bad\u0007name"))
        assertFalse(AidenAgentSliderValidation.isValidLabel("bad\u2028name"))
        assertFalse(AidenAgentSliderValidation.isValidLabel("bad\u202Ename"))
        assertFalse(AidenAgentSliderValidation.isValidLabel(""))
        assertTrue(AidenAgentSliderValidation.isValidSlider(slider))
        assertTrue(AidenAgentSliderValidation.isValidStop(slider.stops[0]))
    }

    @Test
    fun sidewaysDragPreviewsAndLandsOnceWhileUprightDragIsTheSheets() {
        val available = listOf(true, false, true, true, true)
        fun stop(x: Float) = AidenAgentSliderDrag.nearestAvailableStop(available, x, 228f, 14f)
        assertEquals(0, stop(60f))
        assertEquals(3, stop(170f))
        assertNull(AidenAgentSliderDrag.nearestAvailableStop(listOf(false, false, false), 50f, 228f, 14f))

        val drag = AidenAgentSliderDrag()
        drag.moved(12f, 3f, stop(120f))
        assertEquals(2, drag.previewIndex)
        drag.moved(60f, 40f, stop(170f))
        assertEquals(3, drag.previewIndex)
        assertEquals(3, drag.ended())
        assertNull(drag.ended())
        assertNull(drag.previewIndex)

        val upright = AidenAgentSliderDrag()
        upright.moved(3f, 10f, 1)
        upright.moved(90f, 12f, 4)
        assertTrue(upright.isIgnored)
        assertNull(upright.previewIndex)
        assertNull(upright.ended())
        upright.moved(10f, 1f, 4)
        assertEquals(4, upright.ended())
    }

    @Test
    fun presentationStateKeepsTheSheetForTheNewOwnerAcrossARebuild() {
        val presentation = AidenAgentSliderPresentationState()
        presentation.appeared("before")
        presentation.isPresented = true
        assertTrue(presentation.isShownBy("before"))
        presentation.closedBy("before", whileRebuilding = true)
        assertTrue(presentation.isPresented)
        presentation.appeared("after")
        presentation.disappeared("before")
        presentation.closedBy("before", whileRebuilding = false)
        assertTrue(presentation.isPresented)
        assertTrue(presentation.isShownBy("after"))
        assertFalse(presentation.isShownBy("before"))
        presentation.closedBy("after", whileRebuilding = false)
        assertFalse(presentation.isPresented)
    }

    // MARK: - Effective route resolution

    @Test
    fun newSliderChatStartsOnTheMacsLastModelAndLevelNotHome() {
        fun landed(
            catalog: AidenModelCatalog,
            remembered: AidenChatModelSelection? = null,
            exact: Boolean = true
        ) = AidenAgentSliderResolver.resolvedSelection(
            chat = chat(),
            catalog = catalog,
            selectedProviderId = null,
            selectedModelId = null,
            selectedThinkingLevel = null,
            remembered = remembered,
            exactLevels = exact
        )

        val macOnLarge = catalog(defaults = mapOf("providerId" to "acme", "modelId" to "large", "thinkingLevel" to "low"))
        assertEquals(selection("acme", "large", "low"), landed(macOnLarge))
        val onSlider = AidenAgentSliderState(slider, macOnLarge, landed(macOnLarge))
        assertNull(onSlider.currentStop)
        assertTrue(onSlider.canResetToHome)

        val macOnFast = catalog(defaults = mapOf("providerId" to "acme", "modelId" to "small", "thinkingLevel" to "low"))
        assertEquals("fast", AidenAgentSliderState(slider, macOnFast, landed(macOnFast)).currentStop?.id)

        val unfit = catalog(defaults = mapOf("providerId" to "acme", "modelId" to "large", "thinkingLevel" to "medium"))
        assertNull(landed(unfit).thinkingLevel)
        val levelless = catalog(defaults = mapOf("providerId" to "acme", "modelId" to "large"))
        assertEquals("big", AidenAgentSliderState(slider, levelless, landed(levelless)).currentStop?.id)

        val remembered = selection("acme", "small", "medium")
        assertEquals(remembered, landed(macOnLarge, remembered = remembered))
        // Without the slider, a new chat takes the Mac's model at the model's own default.
        assertEquals(selection("acme", "large", "high"), landed(macOnLarge, exact = false))
    }

    @Test
    fun savedChatLevelIsExactWithTheSliderAndTheModelDefaultWithoutIt() {
        fun resolved(level: String?, exact: Boolean) = AidenAgentSliderResolver.resolvedSelection(
            chat = chat("acme", "large", level, messages = listOf(message())),
            catalog = catalog(),
            selectedProviderId = "acme",
            selectedModelId = "large",
            selectedThinkingLevel = null,
            exactLevels = exact
        )
        assertEquals("low", resolved("low", true).thinkingLevel)
        assertNull(resolved(null, true).thinkingLevel)
        assertEquals("high", resolved(null, false).thinkingLevel)
    }

    @Test
    fun rememberedSelectionRequiresVisibleInventoryAndDropsUnsupportedLevels() {
        assertEquals(
            selection("acme", "small", "high"),
            AidenAgentSliderResolver.rememberedSelection(selection("acme", "small", "high"), catalog())
        )
        assertEquals(
            selection("acme", "small", "medium"),
            AidenAgentSliderResolver.rememberedSelection(selection("acme", "small", null), catalog())
        )
        assertEquals(
            selection("acme", "small", "medium"),
            AidenAgentSliderResolver.rememberedSelection(selection("acme", "small", "max"), catalog())
        )
        assertEquals(
            selection("acme", "small", null),
            AidenAgentSliderResolver.rememberedSelection(selection("acme", "small", "max"), catalog(), exactLevels = true)
        )
        assertNull(AidenAgentSliderResolver.rememberedSelection(selection("acme", "hidden", "high"), catalog()))
        assertNull(AidenAgentSliderResolver.rememberedSelection(selection(null, "small", "high"), catalog()))

        val hiddenCatalog = AidenModelCatalog(
            providers = listOf(
                AidenProvider(
                    id = "acme",
                    label = "Acme",
                    models = listOf(small.copy(hidden = true), large)
                )
            ),
            defaults = mapOf("providerId" to "acme", "modelId" to "large"),
            agentSlider = slider
        )
        assertNull(AidenAgentSliderResolver.rememberedSelection(selection("acme", "small", "high"), hiddenCatalog))
        assertEquals(
            selection("acme", "large", "low"),
            AidenAgentSliderResolver.rememberedSelection(selection("acme", "large", "low"), hiddenCatalog)
        )
    }

    @Test
    fun explicitSelectionRejectsUnknownProviderAndNeverInheritsOldLevelWhenModelReplaced() {
        val replacement = AidenAgentSliderResolver.resolvedSelection(
            chat = chat(),
            catalog = catalog(defaults = mapOf("providerId" to "acme", "modelId" to "small", "thinkingLevel" to "medium")),
            selectedProviderId = "gone",
            selectedModelId = "gone-model",
            selectedThinkingLevel = "high",
            hasExplicitSelection = true,
            exactLevels = true
        )
        assertEquals(selection("acme", "small", "medium"), replacement)

        val kept = AidenAgentSliderResolver.resolvedSelection(
            chat = chat(),
            catalog = catalog(),
            selectedProviderId = "acme",
            selectedModelId = "large",
            selectedThinkingLevel = "low",
            hasExplicitSelection = true,
            exactLevels = true
        )
        assertEquals(selection("acme", "large", "low"), kept)
    }

    @Test
    fun sliderAvailabilityNeedsBothCapabilitySidesAndAPersonalChat() {
        val caps = listOf(AidenRemoteCapability.CHAT_AGENT_SLIDER)
        assertEquals(slider, AidenAgentSliderResolver.availableSlider(chat(), catalog(), caps, caps))
        assertNull(AidenAgentSliderResolver.availableSlider(chat(), catalog(), null, caps))
        assertNull(AidenAgentSliderResolver.availableSlider(chat(), catalog(), caps, emptyList()))
        assertNull(AidenAgentSliderResolver.availableSlider(chat(), catalog(slider = null), caps, caps))
        assertNull(AidenAgentSliderResolver.availableSlider(chat(botId = "bot-1"), catalog(), caps, caps))
    }

    @Test
    fun settingsRowSummaryMatchesIOSStates() {
        assertEquals(AidenAgentSliderRowValue.Loading, aidenAgentSliderRowValue(null))
        assertEquals(AidenAgentSliderRowValue.Unavailable, aidenAgentSliderRowValue(null, failed = true))
        assertEquals(AidenAgentSliderRowValue.NotSetUp, aidenAgentSliderRowValue(catalog(slider = null)))
        assertEquals(AidenAgentSliderRowValue.Unreadable, aidenAgentSliderRowValue(catalog(slider = null), unreadable = true))
        assertEquals(AidenAgentSliderRowValue.Home("Mid"), aidenAgentSliderRowValue(catalog()))
    }

    // MARK: - Persistence

    @Test
    fun storeKeepsAgentSliderStopsAndThinkingLevelsPerInstallationAndChat() {
        val store = AidenModelPreferenceStore(tempFolder.root)
        val start = AidenAgentSliderPreference(
            providerId = "acme",
            modelId = "small",
            thinkingLevel = "low",
            stopId = "fast"
        )
        val chatPick = AidenAgentSliderPreference(
            providerId = "acme",
            modelId = "large",
            thinkingLevel = "high",
            stopId = "big"
        )
        store.rememberAgentSliderPreference("mac-a", start)
        store.rememberChatAgentSliderPreference("mac-a", "chat-a", chatPick)
        store.rememberChat("mac-a", "chat-b", selection("acme", "small", "medium"))

        val relaunched = AidenModelPreferenceStore(tempFolder.root)
        assertEquals(start, relaunched.agentSliderPreference("mac-a"))
        assertEquals(start.selection, relaunched.selection("mac-a"))
        assertEquals("low", relaunched.thinkingLevel("mac-a"))
        assertEquals(chatPick, relaunched.chatAgentSliderPreference("mac-a", "chat-a"))
        assertEquals("high", relaunched.chatThinkingLevel("mac-a", "chat-a"))
        assertEquals("fast", relaunched.sliderStopId("mac-a"))
        assertEquals("big", relaunched.sliderStopId("mac-a", "chat-a"))
        assertNull(relaunched.chatAgentSliderPreference("mac-a", "chat-b")?.stopId)

        // Updating only the stop preserves the model and thinking level.
        relaunched.rememberSliderStopId("mac-a", "mid")
        relaunched.rememberSliderStopId("mac-a", "mid", chatId = "chat-a")
        val updated = AidenModelPreferenceStore(tempFolder.root)
        assertEquals("mid", updated.agentSliderPreference("mac-a")?.stopId)
        assertEquals("small", updated.agentSliderPreference("mac-a")?.modelId)
        assertEquals("mid", updated.chatAgentSliderPreference("mac-a", "chat-a")?.stopId)
        assertEquals("high", updated.chatAgentSliderPreference("mac-a", "chat-a")?.thinkingLevel)

        // A full model pick without a stop clears the previous stop.
        updated.remember("mac-a", selection("acme", "large", "high"), asDefault = true)
        updated.rememberChat("mac-a", "chat-a", selection("acme", "small", "medium"))
        val cleared = AidenModelPreferenceStore(tempFolder.root)
        assertNull(cleared.agentSliderPreference("mac-a")?.stopId)
        assertNull(cleared.chatAgentSliderPreference("mac-a", "chat-a")?.stopId)

        cleared.forgetChat("mac-a", "chat-a")
        assertNull(AidenModelPreferenceStore(tempFolder.root).chatAgentSliderPreference("mac-a", "chat-a"))
        cleared.purge("mac-a")
        val purged = AidenModelPreferenceStore(tempFolder.root)
        assertNull(purged.agentSliderPreference("mac-a"))
        assertNull(purged.chatAgentSliderPreference("mac-a", "chat-b"))
        assertNull(purged.sliderStopId("mac-a"))
    }

    @Test
    fun storeReadsOldSnapshotsAndDropsUnsafeStopIds() {
        val directory = tempFolder.newFolder("compat")
        File(directory, "model_preferences.json").writeText(
            """
            {"version":1,"selections":{"mac-a":{"providerId":"acme","modelId":"small","thinkingLevel":"medium"}},
             "recents":{"mac-a":[{"providerId":"acme","modelId":"small"}]},
             "chats":{"mac-a":[{"chatId":"chat-a","entry":{"providerId":"acme","modelId":"large"}}]}}
            """.trimIndent()
        )
        val old = AidenModelPreferenceStore(directory)
        assertEquals(selection("acme", "small", "medium"), old.selection("mac-a"))
        assertEquals(AidenAgentSliderPreference("acme", "small", "medium", null), old.agentSliderPreference("mac-a"))
        assertEquals(selection("acme", "large", null), old.chatSelection("mac-a", "chat-a"))
        assertNull(old.chatAgentSliderPreference("mac-a", "chat-a")?.stopId)

        old.remember("mac-a", selection("acme", "small", "low"), sliderStopId = "bad stop id!")
        assertNull(AidenModelPreferenceStore(directory).agentSliderPreference("mac-a")?.stopId)
        old.rememberAgentSliderPreference(
            "mac-a",
            AidenAgentSliderPreference("acme", "small", "low", "fast"),
            asDefault = true
        )
        val stored = AidenModelPreferenceStore(directory)
        assertEquals("fast", stored.agentSliderPreference("mac-a")?.stopId)
    }

    @Test
    fun preferenceTransportSavesNewChatDefaultSeparatelyFromExistingChatPicks() = runTest {
        val store = AidenModelPreferenceStore(tempFolder.root)
        val host = AidenAgentSliderHostSnapshot("mac-a", catalog(), permitted = true)
        val newChat = AidenAgentSliderChatSnapshot(
            instanceId = "mac-a",
            chatId = "new-chat",
            selection = selection("acme", "small", "medium"),
            isNewChat = true
        )
        val existingChat = AidenAgentSliderChatSnapshot(
            instanceId = "mac-a",
            chatId = "old-chat",
            selection = selection("acme", "small", "medium"),
            isNewChat = false
        )
        val transport = AidenAgentSliderPreferenceTransport(
            store = store,
            hostLoader = { host },
            chatLoader = { _, chatId -> if (chatId == "new-chat") newChat else existingChat }
        )
        assertEquals(host, transport.fetchHost("mac-a"))
        transport.fetchChat("mac-a", "old-chat")

        val existingPick = selection("acme", "large", "high")
        transport.updateChat("mac-a", "old-chat", existingPick, "big")
        assertEquals(
            AidenAgentSliderPreference("acme", "large", "high", "big"),
            store.chatAgentSliderPreference("mac-a", "old-chat")
        )
        assertNull("an existing chat pick never moves where new chats start", store.selection("mac-a"))

        val newPick = selection("acme", "small", "low")
        transport.updateChat("mac-a", "new-chat", newPick, "fast")
        assertEquals(AidenAgentSliderPreference("acme", "small", "low", "fast"), store.agentSliderPreference("mac-a"))
        assertEquals(listOf("small", "large"), store.recentRoutes("mac-a").map { it.modelId })
        assertEquals(store.agentSliderPreference("mac-a"), AidenModelPreferenceStore(tempFolder.root).agentSliderPreference("mac-a"))
    }

    // MARK: - Controller

    private class FakeTransport : AidenAgentSliderTransport {
        var host: AidenAgentSliderHostSnapshot? = null
        var chat: AidenAgentSliderChatSnapshot? = null
        var hostFailure: Exception? = null
        var chatFailure: Exception? = null
        var hostGate: CompletableDeferred<Unit>? = null
        var chatGate: CompletableDeferred<Unit>? = null
        var updateGate: CompletableDeferred<Unit>? = null
        var updateFailure: Exception? = null
        var hostUpdateGate: CompletableDeferred<Unit>? = null
        var hostUpdateFailure: Exception? = null
        val chatUpdates = mutableListOf<Triple<String, String, AidenChatModelSelection>>()
        val hostUpdates = mutableListOf<Pair<List<AidenAgentSliderStop>, String>>()
        var fetchHostCalls = 0
        var fetchChatCalls = 0

        override suspend fun fetchHost(instanceId: String?): AidenAgentSliderHostSnapshot? {
            fetchHostCalls += 1
            hostGate?.await()
            hostFailure?.let { throw it }
            return host
        }

        override suspend fun fetchChat(instanceId: String, chatId: String): AidenAgentSliderChatSnapshot? {
            fetchChatCalls += 1
            chatGate?.await()
            chatFailure?.let { throw it }
            return chat
        }

        override suspend fun updateChat(
            instanceId: String,
            chatId: String,
            selection: AidenChatModelSelection,
            chosenStopId: String?
        ): AidenAgentSliderChatSnapshot {
            chatUpdates += Triple(instanceId, chatId, selection)
            updateGate?.await()
            updateFailure?.let { throw it }
            return requireNotNull(chat).copy(
                selection = selection,
                chosenStopId = chosenStopId,
                hasUnsentPick = true
            )
        }

        override suspend fun updateHost(
            instanceId: String?,
            stops: List<AidenAgentSliderStop>,
            homeStopId: String
        ): AidenAgentSliderHostSnapshot {
            hostUpdates += stops to homeStopId
            hostUpdateGate?.await()
            hostUpdateFailure?.let { throw it }
            val current = requireNotNull(host)
            return current.copy(catalog = current.catalog.copy(agentSlider = AidenAgentSlider(stops, homeStopId)))
        }
    }

    private fun loadedTransport(
        host: AidenAgentSliderHostSnapshot = AidenAgentSliderHostSnapshot("mac-a", catalog(), permitted = true),
        chat: AidenAgentSliderChatSnapshot = AidenAgentSliderChatSnapshot(
            instanceId = "mac-a",
            chatId = "chat-1",
            selection = selection("acme", "small", "medium"),
            canWrite = true
        )
    ) = FakeTransport().apply {
        this.host = host
        this.chat = chat
    }

    @Test
    fun controllerLoadsHostAndChatAndRollsBackFailedSelections() = runTest {
        val dispatcher = StandardTestDispatcher(testScheduler)
        val transport = loadedTransport()
        val controller = AidenAgentSliderController(
            scope = CoroutineScope(dispatcher),
            transport = transport,
            initialInstanceId = "mac-a",
            initialChatId = "chat-1"
        )
        controller.load()
        advanceUntilIdle()
        val loaded = controller.state.value
        assertFalse(loaded.isLoading)
        assertTrue(loaded.showsSlider)
        assertTrue(loaded.sliderState != null)
        assertEquals("mid", loaded.currentStop?.id)
        assertFalse(loaded.canResetToHome)
        assertEquals(selection("acme", "small", "medium"), loaded.selection)
        assertTrue(loaded.valueText().startsWith("Mid, Small, Medium"))

        // Optimistic change shows before the transport settles, then is replaced by its answer.
        val gate = CompletableDeferred<Unit>()
        transport.updateGate = gate
        assertTrue(controller.selectStop("fast"))
        assertEquals("fast", controller.state.value.currentStop?.id)
        assertTrue(controller.state.value.isSavingChat)
        runCurrent()
        assertEquals(1, transport.chatUpdates.size)
        gate.complete(Unit)
        advanceUntilIdle()
        assertFalse(controller.state.value.isSavingChat)
        assertEquals("fast", controller.state.value.currentStop?.id)
        assertEquals("fast", controller.state.value.chat?.chosenStopId)
        assertNull(controller.state.value.chatSaveError)

        // A failed write restores the previous stop and reports the failure.
        val failedGate = CompletableDeferred<Unit>()
        transport.updateGate = failedGate
        transport.updateFailure = IllegalStateException("refused")
        assertTrue(controller.selectStop("big"))
        assertEquals("big", controller.state.value.currentStop?.id)
        runCurrent()
        failedGate.complete(Unit)
        advanceUntilIdle()
        assertEquals("fast", controller.state.value.currentStop?.id)
        assertFalse(controller.state.value.isSavingChat)
        assertEquals(AidenAgentSliderSaveError.FAILED, controller.state.value.chatSaveError)

        // Unavailable stops and invalid stops do nothing and send nothing.
        val updateCount = transport.chatUpdates.size
        assertFalse(controller.selectStop("off"))
        assertFalse(controller.selectStop("missing"))
        assertEquals(updateCount, transport.chatUpdates.size)
    }

    @Test
    fun controllerStepsAndResetsHomeAndHandlesCustomModels() = runTest {
        val dispatcher = StandardTestDispatcher(testScheduler)
        val transport = loadedTransport(
            chat = AidenAgentSliderChatSnapshot(
                instanceId = "mac-a",
                chatId = "chat-1",
                selection = selection("acme", "small", "high")
            )
        )
        val controller = AidenAgentSliderController(
            scope = CoroutineScope(dispatcher),
            transport = transport,
            initialInstanceId = "mac-a",
            initialChatId = "chat-1"
        )
        controller.load()
        advanceUntilIdle()
        assertNull(controller.state.value.currentStop)
        assertTrue(controller.state.value.canResetToHome)

        assertTrue(controller.resetToHome())
        advanceUntilIdle()
        assertEquals("mid", controller.state.value.currentStop?.id)
        assertFalse(controller.state.value.canResetToHome)

        assertFalse(controller.step(0))
        assertTrue(controller.step(1))
        advanceUntilIdle()
        assertEquals("big", controller.state.value.currentStop?.id)
        assertFalse(controller.step(1))
        assertTrue(controller.step(-1))
        advanceUntilIdle()
        assertEquals("mid", controller.state.value.currentStop?.id)
        assertTrue(controller.step(-1))
        advanceUntilIdle()
        assertEquals("fast", controller.state.value.currentStop?.id)
        assertTrue(controller.resetToHome())
        advanceUntilIdle()
        assertEquals("mid", controller.state.value.currentStop?.id)

        // Other models: exact model and level, invalid levels refused, off-stop is Custom.
        assertTrue(controller.selectModel("acme", "small", "high"))
        advanceUntilIdle()
        assertNull(controller.state.value.currentStop)
        assertTrue(controller.state.value.showsSlider)
        assertFalse(controller.selectModel("acme", "small", "max"))
        assertFalse(controller.selectModel("missing", "small", "high"))
        assertFalse(controller.selectModel("acme", "missing", "high"))
        assertTrue(controller.selectModel("other", "other-model", "low"))
        advanceUntilIdle()
        assertEquals("other", controller.state.value.selection?.providerId)
        assertEquals("other-model", controller.state.value.selection?.modelId)
        assertEquals("low", controller.state.value.selection?.thinkingLevel)
    }

    @Test
    fun controllerHonorsAuthorityAndIgnoresStaleAnswers() = runTest {
        val dispatcher = StandardTestDispatcher(testScheduler)
        val transport = loadedTransport(
            host = AidenAgentSliderHostSnapshot("mac-a", catalog(), permitted = false)
        )
        val controller = AidenAgentSliderController(
            scope = CoroutineScope(dispatcher),
            transport = transport,
            initialInstanceId = "mac-a",
            initialChatId = "chat-1"
        )
        controller.load()
        advanceUntilIdle()
        assertFalse(controller.state.value.showsSlider)
        assertFalse(controller.selectStop("fast"))
        assertTrue(transport.chatUpdates.isEmpty())

        // Bot chats never show the slider, nor do read-only chats change stops.
        transport.host = AidenAgentSliderHostSnapshot("mac-a", catalog(), permitted = true)
        transport.chat = transport.chat?.copy(isBotChat = true)
        controller.load()
        advanceUntilIdle()
        assertFalse(controller.state.value.showsSlider)
        assertFalse(controller.selectStop("fast"))

        transport.chat = transport.chat?.copy(isBotChat = false, canWrite = false)
        controller.load()
        advanceUntilIdle()
        assertTrue(controller.state.value.showsSlider)
        assertFalse(controller.state.value.canSelect)
        assertFalse(controller.selectStop("fast"))
        assertTrue(transport.chatUpdates.isEmpty())

        // A response from an earlier binding cannot overwrite the new computer.
        val gate = CompletableDeferred<Unit>()
        transport.hostGate = gate
        controller.bind("mac-b", "chat-2")
        transport.hostGate = gate
        transport.chatGate = null
        controller.load()
        runCurrent()
        controller.bind("mac-c", "chat-3")
        gate.complete(Unit)
        advanceUntilIdle()
        assertEquals("mac-c", controller.state.value.instanceId)
        assertEquals("chat-3", controller.state.value.chatId)
        assertNull(controller.state.value.host)

        // Wrong chat/computer identity from a transport is refused.
        transport.host = AidenAgentSliderHostSnapshot("mac-a", catalog(), permitted = true)
        transport.chat = AidenAgentSliderChatSnapshot("mac-a", "chat-1", selection())
        transport.hostGate = null
        controller.bind("mac-a", "chat-1")
        controller.load()
        advanceUntilIdle()
        assertEquals("mac-a", controller.state.value.host?.instanceId)
        assertEquals("chat-1", controller.state.value.chat?.chatId)
    }

    @Test
    fun controllerSavesAndRollsBackHostConfigWithValidation() = runTest {
        val dispatcher = StandardTestDispatcher(testScheduler)
        val transport = loadedTransport()
        val controller = AidenAgentSliderController(
            scope = CoroutineScope(dispatcher),
            transport = transport,
            initialInstanceId = "mac-a",
            initialChatId = "chat-1"
        )
        controller.load()
        advanceUntilIdle()
        assertFalse(controller.saveSliderConfig(emptyList(), "mid"))
        assertEquals(0, transport.hostUpdates.size)

        val newStops = listOf(
            readyStop("one", "One", thinkingLevel = "low"),
            readyStop("two", "Two", thinkingLevel = "medium"),
            readyStop("three", "Three", thinkingLevel = "high")
        )
        val gate = CompletableDeferred<Unit>()
        transport.hostUpdateGate = gate
        assertTrue(controller.saveSliderConfig(newStops, "two"))
        assertEquals(listOf("one", "two", "three"), controller.state.value.slider?.stops?.map { it.id })
        assertTrue(controller.state.value.isSavingHost)
        runCurrent()
        assertEquals(1, transport.hostUpdates.size)
        gate.complete(Unit)
        advanceUntilIdle()
        assertFalse(controller.state.value.isSavingHost)
        assertNull(controller.state.value.hostSaveError)
        assertEquals("two", controller.state.value.slider?.homeStopId)

        val failGate = CompletableDeferred<Unit>()
        transport.hostUpdateGate = failGate
        transport.hostUpdateFailure = IllegalStateException("refused")
        assertTrue(controller.saveSliderConfig(newStops, "one"))
        assertEquals("one", controller.state.value.slider?.homeStopId)
        runCurrent()
        failGate.complete(Unit)
        advanceUntilIdle()
        assertEquals("two", controller.state.value.slider?.homeStopId)
        assertEquals(AidenAgentSliderSaveError.FAILED, controller.state.value.hostSaveError)
    }

    @Test
    fun settingsLoadsStopsKeepsThemAcrossAFailedRetryAndSeparatesComputers() = runTest {
        val dispatcher = StandardTestDispatcher(testScheduler)
        val transport = loadedTransport()
        val controller = AidenAgentSliderController(
            scope = CoroutineScope(dispatcher),
            transport = transport,
            initialInstanceId = "mac-a"
        )
        controller.loadSettings()
        advanceUntilIdle()
        assertFalse(controller.state.value.settings.isLoading)
        assertEquals("mid", controller.state.value.settings.catalog?.agentSlider?.homeStopId)
        assertNull(controller.state.value.settings.error)

        transport.hostFailure = IllegalStateException("offline")
        controller.loadSettings()
        advanceUntilIdle()
        assertEquals("mid", controller.state.value.settings.catalog?.agentSlider?.homeStopId)
        assertEquals(AidenAgentSliderLoadError.FAILED, controller.state.value.settings.error)

        transport.hostFailure = null
        controller.loadSettings()
        advanceUntilIdle()
        assertNull(controller.state.value.settings.error)
        assertNotNull(controller.state.value.settings.catalog?.agentSlider)

        transport.host = AidenAgentSliderHostSnapshot(
            "mac-b",
            catalog(slider = null),
            unreadable = true,
            permitted = true
        )
        controller.bind("mac-b", null)
        controller.loadSettings()
        advanceUntilIdle()
        val settings = controller.state.value.settings
        assertNull(settings.catalog?.agentSlider)
        assertTrue(settings.unreadable)
        assertEquals(AidenAgentSliderRowValue.Unreadable, aidenAgentSliderRowValue(settings.catalog, settings.unreadable))
        assertEquals(AidenAgentSliderLoadError.NOT_CONNECTED, run {
            val disconnected = AidenAgentSliderController(CoroutineScope(dispatcher), transport)
            disconnected.loadSettings()
            advanceUntilIdle()
            disconnected.state.value.settings.error
        })
    }

    @Test
    fun controllerReportsLoadErrorsAndPersistsSheetPresentation() = runTest {
        val dispatcher = StandardTestDispatcher(testScheduler)
        val transport = loadedTransport()
        transport.chatFailure = IllegalStateException("down")
        val controller = AidenAgentSliderController(
            scope = CoroutineScope(dispatcher),
            transport = transport,
            initialInstanceId = "mac-a",
            initialChatId = "chat-1"
        )
        controller.load()
        advanceUntilIdle()
        assertEquals(AidenAgentSliderLoadError.FAILED, controller.state.value.chatError)
        assertFalse(controller.state.value.showsSlider)

        transport.chatFailure = null
        controller.load()
        advanceUntilIdle()
        assertNull(controller.state.value.chatError)
        assertTrue(controller.state.value.showsSlider)
        controller.setSheetPresented(true)
        assertTrue(controller.state.value.isSheetPresented)
        controller.setSheetPresented(false)
        assertFalse(controller.state.value.isSheetPresented)

        controller.close()
        assertFalse(controller.selectStop("fast"))
    }

    @Test
    fun controllerClearsUnsentPickWhenChatSyncsSoLaterExternalSelectionsLand() = runTest {
        val dispatcher = StandardTestDispatcher(testScheduler)
        val transport = loadedTransport()
        val controller = AidenAgentSliderController(
            scope = CoroutineScope(dispatcher),
            transport = transport,
            initialInstanceId = "mac-a",
            initialChatId = "chat-1"
        )
        controller.load()
        advanceUntilIdle()
        assertFalse(controller.state.value.chat?.hasUnsentPick == true)

        assertTrue(controller.selectStop("fast"))
        assertTrue(controller.state.value.chat?.hasUnsentPick == true)
        advanceUntilIdle()
        assertTrue(controller.state.value.chat?.hasUnsentPick == true)

        controller.markChatSynced()
        assertFalse(controller.state.value.chat?.hasUnsentPick == true)

        val external = selection("acme", "large", null)
        controller.updateChatSelection(external, chosenStopId = "big")
        assertEquals(external, controller.state.value.selection)
        assertEquals("big", controller.state.value.currentStop?.id)
    }

    @Test
    fun slidersConnectedHostFailureIsFailedWhileMissingHostIsNotConnected() = runTest {
        val dispatcher = StandardTestDispatcher(testScheduler)
        val store = AidenModelPreferenceStore(tempFolder.root)
        val failing = AidenAgentSliderPreferenceTransport(
            store = store,
            hostLoader = { throw IllegalStateException("connected host refused the catalog") },
            chatLoader = { _, _ -> null }
        )
        val failed = AidenAgentSliderController(
            scope = CoroutineScope(dispatcher),
            transport = failing,
            initialInstanceId = "mac-a",
            initialChatId = "chat-1"
        )
        failed.load()
        advanceUntilIdle()
        assertEquals(AidenAgentSliderLoadError.FAILED, failed.state.value.hostError)
        assertEquals(AidenAgentSliderLoadError.NOT_CONNECTED, failed.state.value.chatError)
        failed.loadSettings()
        advanceUntilIdle()
        assertEquals(AidenAgentSliderLoadError.FAILED, failed.state.value.settings.error)

        val disconnected = AidenAgentSliderController(
            scope = CoroutineScope(dispatcher),
            transport = AidenAgentSliderPreferenceTransport(
                store = store,
                hostLoader = { null },
                chatLoader = { _, _ -> null }
            ),
            initialInstanceId = "mac-a",
            initialChatId = "chat-1"
        )
        disconnected.load()
        advanceUntilIdle()
        assertEquals(AidenAgentSliderLoadError.NOT_CONNECTED, disconnected.state.value.hostError)
        assertEquals(AidenAgentSliderLoadError.NOT_CONNECTED, disconnected.state.value.chatError)
        disconnected.loadSettings()
        advanceUntilIdle()
        assertEquals(AidenAgentSliderLoadError.NOT_CONNECTED, disconnected.state.value.settings.error)
    }

    @Test
    fun viewModelWithSliderResolvesExactNullLevelAndSendsSaveSelection() {
        val directory = kotlin.io.path.createTempDirectory("aiden-slider-save-").toFile()
        val dispatcher = Executors.newSingleThreadExecutor().asCoroutineDispatcher()
        val server = MockWebServer()
        val wireJson = Json { ignoreUnknownKeys = true; encodeDefaults = true; explicitNulls = false }
        val initialChat = chat(
            providerId = "acme",
            modelId = "large",
            thinkingLevel = null,
            messages = listOf(message())
        )
        val capabilities = listOf(
            AidenRemoteCapability.CHAT_READ,
            AidenRemoteCapability.CHAT_WRITE,
            AidenRemoteCapability.CHAT_AGENT_SLIDER
        )
        val serverInfo = AidenServer(
            instanceId = "mac-a",
            name = "Mac",
            capabilities = capabilities,
            serverCapabilities = capabilities
        )
        val catalogJson = wireJson.encodeToString(catalog())
        val turnBodies = LinkedBlockingQueue<String>()
        val turnArrived = java.util.concurrent.CountDownLatch(1)
        server.dispatcher = object : Dispatcher() {
            override fun dispatch(request: RecordedRequest): MockResponse {
                val path = request.requestUrl!!.encodedPath
                return when {
                    path.endsWith("/server") -> MockResponse().setBody(wireJson.encodeToString(serverInfo))
                    path.endsWith("/models") -> MockResponse().setBody(catalogJson)
                    path.endsWith("/chats/chat-1/turns") -> {
                        turnBodies.add(request.body.readUtf8())
                        turnArrived.countDown()
                        val sent = AidenChatMessage(
                            id = "message-1",
                            role = AidenChatRole.USER,
                            text = "Hello",
                            createdAt = Instant.EPOCH
                        )
                        MockResponse().setResponseCode(202).setBody(
                            """{"turnId":"turn-1","streamId":"stream-1","status":"queued","message":${wireJson.encodeToString(sent)}}"""
                        )
                    }
                    path.endsWith("/chats/chat-1") -> MockResponse().setBody(wireJson.encodeToString(initialChat))
                    else -> MockResponse().setResponseCode(404)
                }
            }
        }
        server.start()
        Dispatchers.setMain(dispatcher)
        val scopeJob = SupervisorJob()
        val viewModels = ViewModelStore()
        try {
            runBlocking(dispatcher) {
                val installations = AidenInstallationStore(directory, InMemoryAidenSecureStore())
                installations.addInstallation(
                    AidenPairingExchange(
                        instanceId = "mac-a",
                        deviceId = "device-a",
                        endpoint = server.url("/api/aiden/v1").toString(),
                        serverSpkiSha256 = "sha256/test",
                        credential = "synthetic-credential",
                        capabilities = capabilities
                    ),
                    null
                )
                val cache = AidenChatCache(directory)
                val drafts = AidenChatDraftStore(directory)
                val coordinator = AidenRemoteCoordinator(
                    installations, directory, cache, drafts,
                    scope = CoroutineScope(dispatcher + scopeJob)
                )
                coordinator.refreshClient()
                withTimeout(5_000) { coordinator.serverInfo.first { it != null } }
                val model = AidenChatViewModel(
                    initialChat.id, coordinator, cache, drafts, initialChat,
                    recoveryClock = { System.nanoTime() / 1_000_000 }
                )
                viewModels.put("slider", model)
                withTimeout(5_000) { model.catalog.first { it != null } }

                // The existing chat's saved null level is exact while the slider is active.
                assertEquals("acme", model.selectedProviderId.value)
                assertEquals("large", model.selectedModelId.value)
                assertNull(model.selectedThinkingLevel.value)

                // Without exactLevel, null takes the model default; with it, null stays null.
                model.selectModel("acme", "large", null)
                assertEquals("high", model.selectedThinkingLevel.value)
                model.selectModel("acme", "large", null, exactLevel = true)
                assertNull(model.selectedThinkingLevel.value)

                model.updateDraft("Hello")
                assertTrue(model.canSend)
                model.send()
                withContext(Dispatchers.IO) { assertTrue(turnArrived.await(5, TimeUnit.SECONDS)) }
                val body = Json.parseToJsonElement(turnBodies.poll()!!).jsonObject
                assertEquals(true, body["saveSelection"]?.jsonPrimitive?.booleanOrNull)
                assertEquals("acme", body["providerId"]?.jsonPrimitive?.contentOrNull)
                assertEquals("large", body["modelId"]?.jsonPrimitive?.contentOrNull)
                assertTrue(body["thinkingLevel"] == null || body["thinkingLevel"] is JsonNull)
                viewModels.clearAndJoin()
            }
        } finally {
            scopeJob.cancel()
            runBlocking(dispatcher) { viewModels.clearAndJoin() }
            Dispatchers.resetMain()
            dispatcher.close()
            server.shutdown()
            directory.deleteRecursively()
        }
    }

    private suspend fun ViewModelStore.clearAndJoin() = withContext(NonCancellable) {
        val jobs = keys().mapNotNull { get(it)?.viewModelScope?.coroutineContext?.get(Job) }
        clear()
        jobs.forEach { it.join() }
    }
}
