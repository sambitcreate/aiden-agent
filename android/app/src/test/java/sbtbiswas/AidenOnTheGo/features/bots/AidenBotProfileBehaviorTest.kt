package sbtbiswas.AidenOnTheGo.features.bots

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.async
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import sbtbiswas.AidenOnTheGo.AidenRemoteContractFixture
import sbtbiswas.AidenOnTheGo.models.*
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteClientException
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteErrorCode
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteErrorEnvelope
import java.io.IOException
import java.util.UUID

class AidenBotProfileBehaviorTest {
    private val json = Json { ignoreUnknownKeys = true }

    private val fixture: AidenRemoteContractFixture by lazy {
        val text = requireNotNull(javaClass.classLoader?.getResourceAsStream("contract.json")) { "contract.json missing" }
            .bufferedReader().use { it.readText() }
        json.decodeFromString(text)
    }

    private fun server(features: List<String>, capabilities: List<AidenRemoteCapability>) = AidenServer(
        instanceId = "mac-1",
        name = "Mac",
        capabilities = capabilities,
        features = features
    )

    // Delete confirmation

    @Test
    fun deleteConfirmationUsesTheExactPermanentEraseCopy() {
        val copy = aidenBotDeleteCopy("Meal Planner")
        assertEquals("Delete Meal Planner?", copy.title)
        assertEquals(
            "This permanently erases Meal Planner's chat, memory, instructions, routines, files, and photo. This can't be undone.",
            copy.message
        )
        assertEquals("Delete Bot", copy.confirm)
        assertEquals("Cancel", copy.cancel)
    }

    @Test
    fun deleteConfirmationTrimsTheNameItQuotes() {
        val copy = aidenBotDeleteCopy("  Scout ")
        assertEquals("Delete Scout?", copy.title)
        assertTrue(copy.message.startsWith("This permanently erases Scout's chat"))
    }

    @Test
    fun deleteIsHiddenUntilTheMacAdvertisesItAndThePhoneMayChangeBots() {
        val deleter = AidenBotDeleter { _, _ -> }
        val writable = listOf(AidenRemoteCapability.BOT_READ, AidenRemoteCapability.BOT_WRITE)

        // Today's Macs: no feature token, so Delete stays hidden even with write access.
        assertFalse(aidenBotDeleteAvailable(server(emptyList(), writable), deleter))
        // Advertised, but this phone was only granted read access.
        assertFalse(aidenBotDeleteAvailable(server(listOf(AIDEN_BOT_DELETE_FEATURE), listOf(AidenRemoteCapability.BOT_READ)), deleter))
        // Advertised and writable, but no client route to call yet.
        assertFalse(aidenBotDeleteAvailable(server(listOf(AIDEN_BOT_DELETE_FEATURE), writable), null))
        assertFalse(aidenBotDeleteAvailable(null, deleter))

        assertTrue(aidenBotDeleteAvailable(server(listOf(AIDEN_BOT_DELETE_FEATURE), writable), deleter))
    }

    // Character

    @Test
    fun characterColoursMatchTheSharedDesktopPalette() {
        val text = requireNotNull(javaClass.classLoader?.getResourceAsStream("contract.json")) { "contract.json" }
            .bufferedReader().use { it.readText() }
        val palette = Json.parseToJsonElement(text)
            .jsonObject.getValue("botAvatarPalette").jsonObject
        val colors = palette.getValue("colors").jsonObject
        fun hex(rgb: Int) = "#%06X".format(rgb and 0xFFFFFF)
        assertEquals(AidenBotAvatarColor.entries.size, colors.size)
        for (color in AidenBotAvatarColor.entries) {
            val name = color.name.lowercase()
            assertEquals("$name differs from desktop", colors.getValue(name).jsonPrimitive.content, hex(AidenBotAvatarColors.rgb(color)))
        }
        assertEquals(palette.getValue("face").jsonPrimitive.content, hex(AidenBotAvatarColors.FACE_RGB))
    }

    @Test
    fun characterResetRestoresTheDesktopDefaultLook() {
        val reset = AidenBotCharacter.reset()
        // The desktop's DEFAULT_BOT_AVATAR is a lilac wisp.
        assertEquals(AidenBotAvatarShape.WISP, reset.shape)
        assertEquals(AidenBotAvatarColor.LILAC, reset.color)
        assertTrue(AidenBotCharacter.isDefault(reset))
    }

    @Test
    fun characterResetOnACustomizedBotSavesOnlyTheAvatar() {
        val bot = fixture.botDetail
        // The fixture Bot is a sky orb, not the default.
        assertFalse(AidenBotCharacter.isDefault(AidenBotCharacter.recipe(bot.avatar.semantic)))

        val patch = requireNotNull(aidenBotCharacterPatch(bot, AidenBotCharacter.reset()))
        val avatar = patch.avatar as AidenBotSemanticAvatar.Recipe
        assertEquals(AidenBotAvatarShape.WISP, avatar.recipe.shape)
        assertEquals(AidenBotAvatarColor.LILAC, avatar.recipe.color)
        assertNull(patch.name)
        assertNull(patch.purpose)
        assertNull(patch.instructions)
        // Revision 27: the greeting is retired, so the wire body is the avatar alone.
        val wire = AidenBotWireJson.json.encodeToJsonElement(AidenBotIdentityPatch.serializer(), patch).jsonObject
        assertEquals(setOf("avatar"), wire.keys)
    }

    @Test
    fun characterResetOnADefaultBotChangesNothing() {
        val bot = fixture.botDetail.copy(
            avatar = fixture.botDetail.avatar.copy(semantic = AidenBotSemanticAvatar.Recipe(AidenBotCharacter.reset()))
        )
        assertNull(aidenBotCharacterPatch(bot, AidenBotCharacter.reset()))
    }

    @Test
    fun characterChoicesChangeOneAxisAndKeepTheOther() {
        val start = AidenBotCharacter.recipe(fixture.botDetail.avatar.semantic)
        val recoloured = AidenBotCharacter.withColor(start, AidenBotAvatarColor.CORAL)
        assertEquals(start.shape, recoloured.shape)
        assertEquals(AidenBotAvatarColor.CORAL, recoloured.color)

        val reshaped = AidenBotCharacter.withShape(recoloured, AidenBotAvatarShape.HEX)
        assertEquals(AidenBotAvatarColor.CORAL, reshaped.color)
        assertEquals(AidenBotAvatarShape.HEX, reshaped.shape)
    }

    @Test
    fun characterOffersEightShapesAndEveryWireColour() {
        assertEquals(8, AidenBotCharacter.SHAPES.toSet().size)
        assertEquals(AidenBotAvatarShape.entries.toSet(), AidenBotCharacter.SHAPES.toSet())
        assertEquals(AidenBotAvatarColor.entries.toSet(), AidenBotCharacter.COLORS.toSet())
    }

    @Test
    fun autoAssignedCharacterIsStablePerNameAndVariesAcrossNames() {
        assertEquals(AidenBotCharacter.autoAssigned("Meal Planner"), AidenBotCharacter.autoAssigned("  meal planner "))
        val looks = listOf("Meal Planner", "Chief of Staff", "Inbox Helper", "Researcher", "Scout", "Coach")
            .map { AidenBotCharacter.autoAssigned(it) }
            .map { it.shape to it.color }
            .toSet()
        assertTrue("expected different looks, got $looks", looks.size > 1)
    }

    // Inline name and subtitle

    @Test
    fun inlineEditsSaveOnlyWhatChanged() {
        val bot = fixture.botDetail
        assertNull(aidenBotIdentityTextPatch(bot, bot.name, bot.purpose))
        assertNull(aidenBotIdentityTextPatch(bot, "  ${bot.name}  ", bot.purpose))

        val renamed = requireNotNull(aidenBotIdentityTextPatch(bot, "Ranger", bot.purpose))
        assertEquals("Ranger", renamed.name)
        assertNull(renamed.purpose)

        val resubtitled = requireNotNull(aidenBotIdentityTextPatch(bot, bot.name, "Plans meals"))
        assertNull(resubtitled.name)
        assertEquals("Plans meals", resubtitled.purpose)
    }

    @Test
    fun clearingTheNameNeverSavesAnEmptyName() {
        val bot = fixture.botDetail
        assertNull(aidenBotIdentityTextPatch(bot, "   ", bot.purpose))
        val onlySubtitle = requireNotNull(aidenBotIdentityTextPatch(bot, "", "New subtitle"))
        assertNull(onlySubtitle.name)
        assertEquals("New subtitle", onlySubtitle.purpose)
    }

    // Create flow

    @Test
    fun subtitleIsTheFirstLineOfTheAnswerWithinTheWireLimit() {
        assertEquals("Plan my meals", aidenBotSubtitle("  Plan my meals \nand buy groceries"))
        val long = "a".repeat(AidenBotWire.MAX_PURPOSE_LENGTH + 40)
        assertEquals(AidenBotWire.MAX_PURPOSE_LENGTH, aidenBotSubtitle(long).length)
        assertEquals("", aidenBotSubtitle("   "))
    }

    @Test
    fun createUsesTheAnswerAsSubtitleAndInstructionsAndOmitsAccess() {
        val request = requireNotNull(
            AidenBotCreateDraft(name = " Meal Planner ", help = "Plan my meals\nKeep it cheap").request()
        )
        assertEquals("Meal Planner", request.name)
        assertEquals("Plan my meals", request.purpose)
        assertEquals("Plan my meals\nKeep it cheap", request.instructions)
        assertEquals(AidenBotSemanticAvatar.Recipe(AidenBotCharacter.autoAssigned("Meal Planner")), request.avatar)
        // Revision 25: no access on the wire means Full; no model is required to create.
        val wire = AidenBotWireJson.json.parseToJsonElement(
            AidenBotWireJson.json.encodeToString(AidenBotCreateRequest.serializer(), request)
        ) as kotlinx.serialization.json.JsonObject
        assertFalse(wire.containsKey("access"))
    }

    @Test
    fun createWithoutAnAnswerFallsBackToDefaultInstructions() {
        val request = requireNotNull(AidenBotCreateDraft(name = "Scout").request())
        assertEquals("", request.purpose)
        assertEquals(AIDEN_BOT_DEFAULT_INSTRUCTIONS, request.instructions)
    }

    @Test
    fun createNeedsAName() {
        assertNull(AidenBotCreateDraft(name = "  ", help = "Anything").request())
    }

    // Advanced

    @Test
    fun advancedFromAnOlderMacsGreetingHasNothingToSave() {
        // A revision-26 Mac still sends the retired greeting on the Bot.
        val raw = AidenBotWireJson.json.encodeToJsonElement(AidenBotDetail.serializer(), fixture.botDetail).jsonObject
        val legacy = JsonObject(raw + ("openingGreeting" to JsonPrimitive("Hi! I'm Scout.")))
        val bot = AidenBotWireJson.json.decodeFromJsonElement(AidenBotDetail.serializer(), legacy)
        assertEquals(fixture.botDetail, bot)

        val catalog = fixture.botCapabilityCatalog
        val draft = requireNotNull(AidenBotAdvancedDraft.fromDetail(bot, catalog))
        // Opening Advanced and saving without a change sends nothing to the Mac.
        assertFalse(draft.changesAccess(bot, catalog))
    }

    private val composioServiceId = "conn_composio_service_v2"
    private val staleComposioId = "conn_composio_partial_v1"
    private fun composioCatalog() = fixture.botCapabilityCatalog.copy(
        connections = listOf(
            AidenBotCapabilityOption(staleComposioId, "Composio", false, "Saved connection access is no longer available."),
            AidenBotCapabilityOption(composioServiceId, "Composio", true,
                "One service allowance; manage enabled apps and tools in Composio.")
        )
    )
    private fun botWithPartialComposio(): AidenBotDetail {
        val saved = requireNotNull(fixture.botPolicyUpdate.response.custom).copy(connectionIds = listOf(staleComposioId))
        return fixture.botDetail.copy(access = fixture.botPolicyUpdate.response.copy(custom = saved),
            modelSelection = AidenBotModelSelection(saved.providerId, saved.modelId))
    }

    @Test
    fun aSingleComposioCatalogChoiceRemainsOneConnectionAllowance() {
        val draft = requireNotNull(AidenBotCustomAccessDraft.fromCatalog(composioCatalog()))
        val update = aidenBotAccessUpdate(false, draft, composioCatalog())
        assertEquals(listOf(composioServiceId), requireNotNull(update.custom).connectionIds)
    }

    @Test
    fun unrelatedModelPickDoesNotReplaceAnOldPartialComposioSelection() {
        val catalog = composioCatalog()
        val original = requireNotNull(AidenBotAdvancedDraft.fromDetail(botWithPartialComposio(), catalog))
        val changed = original.withRecommendedModel(catalog)
        assertEquals(setOf(staleComposioId), changed.customAccess.connectionIDs)
        assertFalse(changed.customAccess.connectionIDs.contains(composioServiceId))
        assertTrue("old selected ID remains a known tombstone", catalog.contains(changed.customAccess.selection()))
        assertFalse(changed.isSaveable(catalog))
        assertTrue(runCatching { changed.accessUpdate(catalog) }.isFailure)
    }

    @Test
    fun explicitlyReplacingStaleComposioWithTheServiceAllowsOnlyThatService() {
        val catalog = composioCatalog()
        val original = requireNotNull(AidenBotAdvancedDraft.fromDetail(botWithPartialComposio(), catalog))
        // The retained unavailable row can be unchecked; the new service is a separate opt-in.
        val removed = original.copy(customAccess = original.customAccess.copy(connectionIDs = original.customAccess.connectionIDs - staleComposioId))
        assertTrue(removed.isSaveable(catalog))
        assertTrue(requireNotNull(removed.accessUpdate(catalog).custom).connectionIds.isEmpty())
        val explicit = removed.copy(customAccess = removed.customAccess.copy(connectionIDs = removed.customAccess.connectionIDs + composioServiceId))
        assertTrue(explicit.isSaveable(catalog))
        val update = requireNotNull(explicit.accessUpdate(catalog).custom)
        assertEquals(listOf(composioServiceId), update.connectionIds)
        assertFalse(update.connectionIds.contains(staleComposioId))
        assertEquals(original.customAccess.fileScopeIDs, update.fileScopeIds.toSet())
        assertEquals(original.customAccess.skillIDs, update.skillIds.toSet())
    }

    // Routines: the daily check-in suggestion

    @Test
    fun theDailyCheckInOpensTheEditorPrefilledAndOnlySaveCreatesIt() {
        val text = requireNotNull(javaClass.classLoader?.getResourceAsStream("contract.json")) { "contract.json missing" }
            .bufferedReader().use { it.readText() }
        val suggestion = AidenBotWireJson.json.decodeFromJsonElement(
            AidenBotRoutineSuggestionList.serializer(),
            json.parseToJsonElement(text).jsonObject.getValue("botRoutineSuggestions")
        ).suggestions.single()

        val draft = AidenBotRoutineDraft.from(suggestion)
        assertEquals(AidenBotRoutineFrequency.DAILY, draft.frequency)
        assertEquals("09:00", draft.time)
        assertTrue(draft.canSave)
        // Save sends exactly the suggestion, in the phone's own time zone.
        assertEquals(
            AidenBotRoutineCreateRequest(
                name = "Daily check-in",
                schedule = AidenBotRoutineSchedule.Daily("09:00"),
                message = suggestion.prompt,
                timezone = "Europe/Paris"
            ),
            draft.createRequest("Europe/Paris")
        )
        // The person can change it before saving.
        assertEquals(AidenBotRoutineSchedule.Daily("07:30"), draft.copy(hour = 7, minute = 30).createRequest("UTC")?.schedule)
    }

    // Memory row

    private fun memoryView(user: Int, notes: Int, readable: Boolean = true): AidenBotMemory {
        fun store(count: Int, seed: Int) = AidenBotMemoryStore(
            entries = (0 until count).map { AidenBotMemoryEntry("%016x".format(seed + it), "Entry $it") },
            usedChars = count * 7,
            limitChars = 1_375,
            overBudget = false
        )
        return AidenBotMemory("bot_fixture_01", "9f2c1a0b7d3e4f51", readable, store(notes, 100), store(user, 0), null)
    }

    @Test
    fun memoryRowCountsEverythingBothGroupsHold() {
        val text = requireNotNull(javaClass.classLoader?.getResourceAsStream("contract.json")) { "contract.json missing" }
            .bufferedReader().use { it.readText() }
        val fixtureView = AidenBotWireJson.json.decodeFromJsonElement(
            AidenBotMemory.serializer(),
            json.parseToJsonElement(text).jsonObject.getValue("botMemory")
        )
        // Two things about the person and one note.
        assertEquals(AidenBotMemorySummary.Things(3), AidenBotMemorySummary.of(fixtureView))
        assertEquals(AidenBotMemorySummary.Things(1), AidenBotMemorySummary.of(memoryView(user = 1, notes = 0)))
        assertEquals(AidenBotMemorySummary.Things(6), AidenBotMemorySummary.of(memoryView(user = 2, notes = 4)))
    }

    @Test
    fun memoryRowSaysNothingYetWhenEmptyAndFlagsUnreadableFiles() {
        assertEquals(AidenBotMemorySummary.Empty, AidenBotMemorySummary.of(memoryView(user = 0, notes = 0)))
        // Unreadable wins over whatever the stores happen to list.
        assertEquals(AidenBotMemorySummary.Unreadable, AidenBotMemorySummary.of(memoryView(user = 0, notes = 0, readable = false)))
    }

    @Test
    fun useRecommendedPicksTheFirstAvailableModel() {
        val catalog = fixture.botCapabilityCatalog
        val draft = requireNotNull(AidenBotAdvancedDraft.fromDetail(fixture.botDetail, catalog))
        val other = catalog.providers.flatMap { p -> p.models.filter { it.available }.map { p.id to it.id } }.last()
        val moved = draft.copy(customAccess = draft.customAccess.copy(providerID = other.first, modelID = other.second))
        val recommended = moved.withRecommendedModel(catalog)
        val first = requireNotNull(AidenBotCustomAccessDraft.fromCatalog(catalog))
        assertEquals(first.modelID, recommended.customAccess.modelID)
        assertNotEquals(other.second, recommended.customAccess.modelID)
    }

    // Revision 37 (`bot:handoffs`): Pause Bot and Resume Bot

    private val pausedBot: AidenBotDetail by lazy {
        val text = requireNotNull(javaClass.classLoader?.getResourceAsStream("contract.json")) { "contract.json missing" }
            .bufferedReader().use { it.readText() }
        val element = json.parseToJsonElement(text).jsonObject.getValue("botHandoffs").jsonObject.getValue("pausedDetail")
        AidenBotWireJson.json.decodeFromJsonElement(AidenBotDetail.serializer(), element)
    }

    @Test
    fun pauseIsOfferedOnlyToAPhoneTheMacSendsHandoffsToThatMayChangeBots() {
        val writable = listOf(AidenRemoteCapability.BOT_READ, AidenRemoteCapability.BOT_WRITE)
        fun mac(held: List<AidenRemoteCapability>, offered: List<AidenRemoteCapability>) =
            AidenServer(instanceId = "mac-1", name = "Mac", capabilities = held, serverCapabilities = (held + offered).distinct())
        val holder = mac(writable + AidenRemoteCapability.BOT_HANDOFFS, emptyList())
        assertTrue(aidenBotOffersPause(holder, canWriteBots = true, bot = pausedBot))
        assertFalse("offered, not yet held", aidenBotOffersPause(mac(writable, listOf(AidenRemoteCapability.BOT_HANDOFFS)), true, pausedBot))
        assertFalse("an older Mac", aidenBotOffersPause(mac(writable, emptyList()), true, pausedBot))
        assertFalse("a phone that may only read Bots", aidenBotOffersPause(holder, canWriteBots = false, bot = pausedBot))
        assertFalse("a Bot without a durable session", aidenBotOffersPause(holder, true, pausedBot.copy(sessionState = null, paused = false)))
        assertFalse(aidenBotOffersPause(null, true, pausedBot))
    }

    private class PauseTransport : AidenBotPauseTransport {
        val calls = mutableListOf<Pair<Boolean, UUID>>()
        val failures = ArrayDeque<Exception>()
        var gate: CompletableDeferred<Unit>? = null
        var resumeView = AidenBotSessionStateView(AidenBotSessionState.IDLE, false)

        override suspend fun pause(botId: String, key: UUID): AidenBotSessionStateView {
            calls += true to key
            gate?.await()
            failures.removeFirstOrNull()?.let { throw it }
            return AidenBotSessionStateView(AidenBotSessionState.PAUSED, false)
        }

        override suspend fun unpause(botId: String, key: UUID): AidenBotSessionStateView {
            calls += false to key
            gate?.await()
            failures.removeFirstOrNull()?.let { throw it }
            return resumeView
        }
    }

    @OptIn(ExperimentalCoroutinesApi::class)
    @Test
    fun pauseAndResumeSettleOnTheMacsAnswerAndALostRequestReusesItsKey() = runTest {
        val idle = pausedBot.withSessionState(AidenBotSessionStateView(AidenBotSessionState.IDLE, false))
        assertFalse(idle.paused)
        val transport = PauseTransport()
        val control = AidenBotPauseControl()

        // A dropped connection may have reached the Mac: trying again replays the same key.
        transport.failures += IOException("offline")
        assertTrue(runCatching { control.set(transport, idle, pause = true) }.exceptionOrNull() is IOException)
        val paused = requireNotNull(control.set(transport, idle, pause = true))
        assertEquals(transport.calls[0].second, transport.calls[1].second)
        assertTrue(paused.paused)
        assertEquals(AidenBotSessionState.PAUSED, paused.sessionState)

        // A reply the pause cut short comes back interrupted, and the flag goes with the pause.
        transport.resumeView = AidenBotSessionStateView(AidenBotSessionState.INTERRUPTED, true)
        val resumed = requireNotNull(control.set(transport, paused, pause = false))
        assertFalse(resumed.paused)
        assertEquals(AidenBotSessionState.INTERRUPTED, resumed.sessionState)

        // The Mac answered with an error: that attempt is over, and the next is a new request.
        transport.failures += AidenRemoteClientException.Server(
            409,
            AidenRemoteErrorEnvelope.Body(AidenRemoteErrorCode.REVISION_CONFLICT, "Nope.", "req_1", false)
        )
        assertTrue(runCatching { control.set(transport, idle, pause = true) }.exceptionOrNull() is AidenRemoteClientException.Server)
        control.set(transport, idle, pause = true)
        assertNotEquals(transport.calls[3].second, transport.calls[4].second)

        // One at a time.
        transport.gate = CompletableDeferred()
        val first = async { control.set(transport, idle, pause = true) }
        runCurrent()
        assertTrue(control.isBusy)
        assertNull(control.set(transport, idle, pause = true))
        transport.gate!!.complete(Unit)
        assertNotNull(first.await())
        assertEquals(6, transport.calls.size)
    }

    @Test
    fun messagingGlobalAvailabilityRequiresNegotiationAndSettings() {
        assertFalse(aidenBotMessagingAvailable(emptyList(), AidenBotMessagingSettings(true)))
        assertFalse(aidenBotMessagingAvailable(listOf(AidenRemoteCapability.BOT_MESSAGING), null))
        assertTrue(aidenBotMessagingAvailable(listOf(AidenRemoteCapability.BOT_MESSAGING), AidenBotMessagingSettings(false)))
        assertFalse(aidenBotMessagingControlsEnabled(null, true, false))
        assertFalse(aidenBotMessagingControlsEnabled(AidenBotMessagingSettings(false), true, false))
        assertFalse(aidenBotMessagingControlsEnabled(AidenBotMessagingSettings(true), false, false))
        assertFalse(aidenBotMessagingControlsEnabled(AidenBotMessagingSettings(true), true, true))
        assertTrue(aidenBotMessagingControlsEnabled(AidenBotMessagingSettings(true), true, false))
    }

    @OptIn(kotlinx.coroutines.ExperimentalCoroutinesApi::class)
    @Test
    fun messagingGlobalSaveShowsOptimismRollsBackAndAcceptsLostAnswer() = runTest {
        val response = CompletableDeferred<AidenBotMessagingSettings>()
        var authoritative = AidenBotMessagingSettings(true)
        var writes = 0
        val controller = AidenBotMessagingController(send = { writes++; response.await() }, read = { authoritative })
        controller.adopt(authoritative)
        val save = async { controller.save(false) }
        runCurrent()
        assertEquals(false, controller.state.value.settings?.enabled)
        assertTrue(controller.state.value.saving)
        controller.save(true)
        assertEquals(1, writes)
        response.completeExceptionally(IOException("response lost"))
        save.await()
        assertEquals(true, controller.state.value.settings?.enabled)
        assertTrue(controller.state.value.failed)
        val landed = AidenBotMessagingController(send = { throw IOException("response lost") }, read = { AidenBotMessagingSettings(false) })
        landed.adopt(authoritative)
        landed.save(false)
        assertEquals(false, landed.state.value.settings?.enabled)
        assertFalse(landed.state.value.failed)
    }

    @OptIn(kotlinx.coroutines.ExperimentalCoroutinesApi::class)
    @Test
    fun messagingStaleListAndSwitchedPairingCannotOverwriteNewState() = runTest {
        val oldRead = CompletableDeferred<AidenBotMessagingSettings?>()
        var current = true
        val controller = AidenBotMessagingController(send = { AidenBotMessagingSettings(it) }, read = { oldRead.await() }, current = { current })
        controller.adopt(AidenBotMessagingSettings(true))
        val refresh = async { controller.refresh() }
        runCurrent()
        controller.save(false)
        oldRead.complete(AidenBotMessagingSettings(true))
        refresh.await()
        assertEquals(false, controller.state.value.settings?.enabled)
        current = false
        controller.adopt(AidenBotMessagingSettings(true))
        controller.save(true)
        assertEquals(false, controller.state.value.settings?.enabled)
    }

    @Test
    fun messagingIdentitySaveKeepsOtherFieldAndLatestRevision() = runTest {
        val original = fixture.botDetail.copy(botMessaging = AidenBotMessaging(true, true))
        val revisions = mutableListOf<String>()
        val patches = mutableListOf<AidenBotIdentityPatch>()
        val editor = AidenBotIdentityEditor(original, save = { baseline, patch ->
            revisions += baseline.revision
            patches += patch
            baseline.applying(patch).copy(revision = "new_revision")
        })
        editor.edit(AidenBotIdentityPatch(botMessaging = AidenBotMessagingPatch(receive = false)))
        assertEquals(AidenBotMessaging(false, true), editor.state.value.bot.botMessaging)
        editor.edit(AidenBotIdentityPatch(botMessaging = AidenBotMessagingPatch(send = false)))
        assertEquals(listOf(original.revision, "new_revision"), revisions)
        assertNull(patches.first().name)
        assertNull(patches.first().botMessaging?.send)
        assertNull(patches.last().botMessaging?.receive)
        assertEquals(AidenBotMessaging(false, false), editor.state.value.bot.botMessaging)
    }

    @Test
    fun messagingIdentityFailureRollsBackToLatestHostFields() = runTest {
        val original = fixture.botDetail.copy(botMessaging = AidenBotMessaging(true, true))
        val authority = original.copy(botMessaging = AidenBotMessaging(true, false), revision = "host_changed")
        val editor = AidenBotIdentityEditor(original,
            save = { _, _ -> throw IOException("response lost") }, refresh = { authority })
        editor.edit(AidenBotIdentityPatch(botMessaging = AidenBotMessagingPatch(receive = false)))
        assertEquals("host_changed", editor.state.value.bot.revision)
        assertEquals(AidenBotMessaging(true, false), editor.state.value.bot.botMessaging)
        assertNotNull(editor.state.value.failure)
        assertFalse(editor.state.value.isSaving)
    }
}
