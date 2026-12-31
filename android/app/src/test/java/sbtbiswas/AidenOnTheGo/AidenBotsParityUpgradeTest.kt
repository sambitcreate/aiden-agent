package sbtbiswas.AidenOnTheGo

import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test
import sbtbiswas.AidenOnTheGo.config.AidenPalette
import sbtbiswas.AidenOnTheGo.config.AidenThemeCatalog
import sbtbiswas.AidenOnTheGo.config.AidenThemePresetID
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotAdvancedDraft
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotAllowedController
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotAllowedError
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotAllowedTransport
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotCharacter
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotGlanceAction
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotHatchFlow
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotHatchMachineOption
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotHatchStep
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotPhotoModelNeed
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotProfileGlance
import sbtbiswas.AidenOnTheGo.features.bots.AidenBotTool
import sbtbiswas.AidenOnTheGo.features.bots.aidenBotAvailableTools
import sbtbiswas.AidenOnTheGo.features.bots.aidenBotTileSecondaryColor
import sbtbiswas.AidenOnTheGo.features.bots.aidenBotVisionModelPickerProviders
import sbtbiswas.AidenOnTheGo.features.bots.aidenBotWashColor
import sbtbiswas.AidenOnTheGo.features.bots.aidenFormatAllowedAddedDate
import sbtbiswas.AidenOnTheGo.features.bots.aidenFormatPeerExchangeState
import sbtbiswas.AidenOnTheGo.features.bots.aidenFormatPeerMessageKind
import sbtbiswas.AidenOnTheGo.features.bots.aidenFormatPeerReturnState
import sbtbiswas.AidenOnTheGo.features.bots.aidenFormatThinkingLevel
import sbtbiswas.AidenOnTheGo.features.bots.aidenPeerExchangeStateLabelRes
import sbtbiswas.AidenOnTheGo.features.bots.aidenPeerMessageKindLabelRes
import sbtbiswas.AidenOnTheGo.features.bots.aidenPeerReturnStateLabelRes
import sbtbiswas.AidenOnTheGo.features.bots.aidenRoutineThinkingLevelLabelRes
import sbtbiswas.AidenOnTheGo.features.bots.optimistic
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineFinish
import sbtbiswas.AidenOnTheGo.features.shared.AidenMachineKind
import sbtbiswas.AidenOnTheGo.features.shell.AidenBotsAvailability
import sbtbiswas.AidenOnTheGo.features.shell.AidenMachineLabel
import sbtbiswas.AidenOnTheGo.features.shell.AidenMachineStatus
import sbtbiswas.AidenOnTheGo.features.shell.AidenUnifiedBotMachine
import sbtbiswas.AidenOnTheGo.features.shell.AidenUnifiedBotsProjection
import sbtbiswas.AidenOnTheGo.features.shell.aidenSortUnifiedBotRows
import sbtbiswas.AidenOnTheGo.models.AidenBotAccessMode
import sbtbiswas.AidenOnTheGo.models.AidenBotAccessView
import sbtbiswas.AidenOnTheGo.models.AidenBotAllowedEntry
import sbtbiswas.AidenOnTheGo.models.AidenBotAllowedList
import sbtbiswas.AidenOnTheGo.models.AidenBotAvatarColor
import sbtbiswas.AidenOnTheGo.models.AidenBotAvatarView
import sbtbiswas.AidenOnTheGo.models.AidenBotCapabilityCatalog
import sbtbiswas.AidenOnTheGo.models.AidenBotCapabilityOption
import sbtbiswas.AidenOnTheGo.models.AidenBotConversationActivityState
import sbtbiswas.AidenOnTheGo.models.AidenBotConversationItem
import sbtbiswas.AidenOnTheGo.models.AidenBotDetail
import sbtbiswas.AidenOnTheGo.models.AidenBotFileScopeKind
import sbtbiswas.AidenOnTheGo.models.AidenBotFileScopeOption
import sbtbiswas.AidenOnTheGo.models.AidenBotHealth
import sbtbiswas.AidenOnTheGo.models.AidenBotModelOption
import sbtbiswas.AidenOnTheGo.models.AidenBotModelSelection
import sbtbiswas.AidenOnTheGo.models.AidenBotProviderOption
import sbtbiswas.AidenOnTheGo.models.AidenBotSemanticAvatar
import sbtbiswas.AidenOnTheGo.models.AidenBotSessionState
import sbtbiswas.AidenOnTheGo.models.AidenBotSummary
import sbtbiswas.AidenOnTheGo.models.AidenPeerExchangeState
import sbtbiswas.AidenOnTheGo.models.AidenPeerMessageKind
import sbtbiswas.AidenOnTheGo.models.AidenPeerReturnState
import sbtbiswas.AidenOnTheGo.models.AidenRoutineThinkingLevel
import sbtbiswas.AidenOnTheGo.protocol.AidenBotContractException
import java.io.IOException
import java.time.Instant
import java.time.ZoneOffset
import java.util.Locale

class AidenBotsParityUpgradeTest {
    private val now: Instant = Instant.parse("2026-11-12T15:30:00Z")

    private fun botSummary(
        id: String,
        name: String,
        updatedAt: Instant,
        purpose: String = ""
    ) = AidenBotSummary(
        id = id,
        name = name,
        purpose = purpose,
        avatar = AidenBotAvatarView(semantic = AidenBotSemanticAvatar.Recipe(AidenBotCharacter.DEFAULT)),
        health = AidenBotHealth.READY,
        sessionState = AidenBotSessionState.IDLE,
        createdAt = updatedAt.minusSeconds(3600),
        updatedAt = updatedAt,
        revision = "rev-$id"
    )

    private fun visionCatalog(includeImageModel: Boolean = true): AidenBotCapabilityCatalog {
        val models = buildList {
            add(AidenBotModelOption("text-only", "Text Only", available = true, supportsImages = false))
            if (includeImageModel) {
                add(AidenBotModelOption("vision-pro", "Vision Pro", available = true, supportsImages = true))
                add(AidenBotModelOption("vision-alt", "Vision Alt", available = true, supportsImages = true))
            }
            add(AidenBotModelOption("vision-off", "Vision Off", available = false, supportsImages = true))
        }
        return AidenBotCapabilityCatalog(
            revision = "cat-1",
            providers = listOf(AidenBotProviderOption("prov-1", "Provider One", available = true, models = models)),
            fileScopes = listOf(
                AidenBotFileScopeOption("scope.bot_home", "Bot folder", available = true, kind = AidenBotFileScopeKind.BOT_HOME)
            ),
            shellAvailable = true,
            connections = listOf(AidenBotCapabilityOption("conn.calendar", "Calendar", available = true)),
            skills = listOf(AidenBotCapabilityOption("skill.research", "Research", available = true)),
            otherCapabilities = listOf(
                AidenBotCapabilityOption("cap.web", "Web search", available = true),
                AidenBotCapabilityOption("cap.browser", "Browser", available = true)
            ),
            skillsEnabled = true
        )
    }

    private fun botDetail(
        modelSelection: AidenBotModelSelection? = AidenBotModelSelection("prov-1", "text-only"),
        visionModelSelection: AidenBotModelSelection? = null
    ) = AidenBotDetail(
        id = "bot-1",
        name = "Helper",
        purpose = "Helps out",
        instructions = "Be concise.",
        avatar = AidenBotAvatarView(semantic = AidenBotSemanticAvatar.Recipe(AidenBotCharacter.DEFAULT)),
        health = AidenBotHealth.READY,
        sessionState = AidenBotSessionState.IDLE,
        access = AidenBotAccessView(
            botId = "bot-1",
            accessMode = AidenBotAccessMode.FULL,
            revision = "acc-1",
            policyEpoch = "epoch-1",
            summary = "Full access"
        ),
        modelSelection = modelSelection,
        visionModelSelection = visionModelSelection,
        createdAt = now.minusSeconds(7200),
        updatedAt = now,
        revision = "rev-1"
    )

    @Test
    fun unifiedBotsTabSortsByConversationActivityBeforeBotUpdatedAt() {
        val label = AidenMachineLabel("mac-1", "Studio Mac", AidenMachineKind.IMAC, AidenMachineFinish.BLUE)
        val machine = AidenUnifiedBotMachine(
            label = label,
            deviceId = "dev-1",
            status = AidenMachineStatus.ONLINE,
            availability = AidenBotsAvailability.Available(canWrite = true),
            bots = listOf(
                botSummary("older-bot-active-chat", "Writer", now.minusSeconds(3600)),
                botSummary("newer-bot-no-chat", "Scout", now.minusSeconds(300)),
                botSummary("oldest", "Archive", now.minusSeconds(7200))
            ),
            conversations = listOf(
                AidenBotConversationItem(
                    chatId = "chat-writer",
                    botId = "older-bot-active-chat",
                    title = "Release",
                    preview = "Just replied",
                    activityState = AidenBotConversationActivityState.IDLE,
                    canRespondToApproval = false,
                    createdAt = now.minusSeconds(7200),
                    updatedAt = now.minusSeconds(60),
                    revision = "rev-chat-1"
                )
            )
        )

        val projection = AidenUnifiedBotsProjection.make(
            machines = listOf(machine),
            sortByConversationActivity = true
        )
        assertEquals(
            listOf("older-bot-active-chat", "newer-bot-no-chat", "oldest"),
            projection.sections.single().rows.map { it.bot.id }
        )
        assertEquals(
            projection.sections.single().rows,
            aidenSortUnifiedBotRows(projection.sections.single().rows.reversed())
        )
    }

    @Test
    fun tileSecondaryTextMaintainsAaContrastOverEveryAvatarWash() {
        val presets = AidenThemePresetID.entries.filter { !it.isDynamic }
        for (preset in presets) {
            for (isDark in listOf(false, true)) {
                val palette = AidenThemeCatalog.palette(preset, isDark)
                for (color in AidenBotAvatarColor.entries) {
                    val wash = aidenBotWashColor(color, palette)
                    val ink = aidenBotTileSecondaryColor(wash, palette)
                    val ratio = AidenPalette.contrastRatio(ink, wash)
                    assertTrue(
                        "Expected >= 4.5 contrast for ${preset.name}/${if (isDark) "dark" else "light"}/${color.name}, got $ratio",
                        ratio >= 4.5
                    )
                }
            }
        }
    }

    @Test
    fun disableToolAvailableToolsExcludesWebSearchMatchingIosFullAccessOthers() {
        val catalog = visionCatalog()
        val tools = aidenBotAvailableTools(catalog, "Run commands")
        assertTrue(tools.any { it.first == AidenBotTool.Shell && it.second == "Run commands" })
        assertTrue(tools.any { it.first == AidenBotTool.Connection("conn.calendar") })
        assertTrue(tools.any { it.first == AidenBotTool.Skill("skill.research") })
        assertTrue(tools.any { it.first == AidenBotTool.Other("cap.browser") })
        assertFalse(tools.any { it.first == AidenBotTool.Other("cap.web") || it.second == "Web search" })
    }

    @Test
    fun advancedDraftHandlesVisionModelNeedSuggestionValidationAndOptimisticUpdate() {
        val catalog = visionCatalog(includeImageModel = true)
        val detail = botDetail(modelSelection = AidenBotModelSelection("prov-1", "text-only"))
        val draft = requireNotNull(AidenBotAdvancedDraft.fromDetail(detail, catalog))

        assertEquals(AidenBotPhotoModelNeed.CHOOSE, draft.photoModelNeed(catalog))
        assertEquals("prov-1", draft.visionProviderID)
        assertEquals("vision-pro", draft.visionModelID)
        assertTrue(draft.isSaveable(catalog))

        val switchedVision = draft.withVisionModel("prov-1", "vision-alt", catalog)
        assertEquals("vision-alt", switchedVision.visionModelID)
        assertTrue(switchedVision.changesAccess(detail, catalog))
        assertEquals(
            AidenBotModelSelection("prov-1", "vision-alt"),
            switchedVision.optimistic(detail, catalog).visionModelSelection
        )

        // Unavailable or text-only models are rejected by withVisionModel.
        assertEquals(switchedVision, switchedVision.withVisionModel("prov-1", "vision-off", catalog))
        assertEquals(switchedVision, switchedVision.withVisionModel("prov-1", "text-only", catalog))

        // Clearing vision on a text-only primary when image models exist makes the draft unsaveable.
        val missingVision = draft.copy(visionProviderID = null, visionModelID = null)
        assertFalse(missingVision.isSaveable(catalog))
        assertThrows(AidenBotContractException.InvalidCombination::class.java) {
            missingVision.visionSelection(catalog)
        }

        // Switching primary to an image-capable model clears vision need & companion selection.
        val multimodal = draft.withModel("prov-1", "vision-pro", catalog)
        assertEquals(AidenBotPhotoModelNeed.NONE, multimodal.photoModelNeed(catalog))
        assertNull(multimodal.visionProviderID)
        assertNull(multimodal.visionModelID)

        // Vision picker providers contain only vision-capable models.
        val visionProviders = aidenBotVisionModelPickerProviders(catalog)
        assertEquals(1, visionProviders.size)
        assertEquals(listOf("vision-pro", "vision-alt", "vision-off"), visionProviders.single().models.map { it.id })

        // Without any usable image model, photoModelNeed reports UNAVAILABLE and stays saveable.
        val textOnlyCatalog = visionCatalog(includeImageModel = false)
        val textOnlyDraft = requireNotNull(AidenBotAdvancedDraft.fromDetail(detail, textOnlyCatalog))
        assertEquals(AidenBotPhotoModelNeed.UNAVAILABLE, textOnlyDraft.photoModelNeed(textOnlyCatalog))
        assertNull(textOnlyDraft.visionSelection(textOnlyCatalog))
        assertTrue(textOnlyDraft.isSaveable(textOnlyCatalog))
    }

    @Test
    fun hatchFlowSupportsMultiMachineOptionAndStepProgression() {
        val machines = listOf(
            AidenBotHatchMachineOption("mac-1", "Studio Mac", null, isOffline = false, canStart = true),
            AidenBotHatchMachineOption("mac-2", "Travel Mac", "Offline", isOffline = true, canStart = false)
        )
        assertEquals(2, machines.size)

        val flow = AidenBotHatchFlow()
        assertEquals(AidenBotHatchStep.LOOK, flow.step)
        assertEquals(0, flow.position(showsComputer = true).index)
        assertEquals(4, flow.position(showsComputer = true).count)
        assertTrue(flow.advance(showsComputer = true))
        assertEquals(AidenBotHatchStep.NAME, flow.step)
        assertTrue(flow.advance(showsComputer = true))
        assertEquals(AidenBotHatchStep.COMPUTER, flow.step)
        assertFalse(flow.canContinue(showsComputer = true, nameIsValid = true, machineCanStart = false))
        assertTrue(flow.canContinue(showsComputer = true, nameIsValid = true, machineCanStart = true))
        assertTrue(flow.advance(showsComputer = true))
        assertEquals(AidenBotHatchStep.CONNECTIONS, flow.step)
        assertTrue(flow.isLast(showsComputer = true))
    }

    @Test
    fun thinkingLevelAndPeerEnumsFormatHumanReadableLabels() {
        assertEquals("Off", aidenFormatThinkingLevel(AidenRoutineThinkingLevel.OFF))
        assertEquals("Extra high", aidenFormatThinkingLevel(AidenRoutineThinkingLevel.XHIGH))
        for (level in AidenRoutineThinkingLevel.entries) {
            assertTrue(aidenFormatThinkingLevel(level).isNotBlank())
            assertTrue(aidenRoutineThinkingLevelLabelRes(level) != 0)
        }

        assertEquals("FYI", aidenFormatPeerMessageKind(AidenPeerMessageKind.FYI))
        assertEquals("Request", aidenFormatPeerMessageKind(AidenPeerMessageKind.REQUEST))
        for (kind in AidenPeerMessageKind.entries) {
            assertTrue(aidenFormatPeerMessageKind(kind).isNotBlank())
            assertTrue(aidenPeerMessageKindLabelRes(kind) != 0)
        }

        assertEquals("Completed", aidenFormatPeerExchangeState(AidenPeerExchangeState.COMPLETED))
        for (state in AidenPeerExchangeState.entries) {
            assertTrue(aidenFormatPeerExchangeState(state).isNotBlank())
            assertTrue(aidenPeerExchangeStateLabelRes(state) != 0)
        }

        assertEquals("Not applicable", aidenFormatPeerReturnState(AidenPeerReturnState.NOT_APPLICABLE))
        assertEquals("Delivered", aidenFormatPeerReturnState(AidenPeerReturnState.DELIVERED))
        for (returnState in AidenPeerReturnState.entries) {
            assertFalse(aidenFormatPeerReturnState(returnState).contains('_'))
            assertTrue(aidenPeerReturnStateLabelRes(returnState) != 0)
        }
    }

    @Test
    fun allowedDatesUseLocalizedFormatAndControllerTracksErrorKinds() = runTest {
        val formatted = aidenFormatAllowedAddedDate(
            instant = Instant.parse("2026-11-04T12:00:00Z"),
            zone = ZoneOffset.UTC,
            locale = Locale.US
        )
        assertNotEquals("2026-11-04", formatted)
        assertTrue(formatted.contains("2026"))

        val entry = AidenBotAllowedEntry(
            id = "rule-1",
            kind = "action",
            what = "Send calendar invite",
            addedAt = now,
            uses = 2L,
            lastUsedAt = now
        )
        var failList = true
        var failRemove = false
        val transport = object : AidenBotAllowedTransport {
            override suspend fun list(botId: String, cursor: String?): AidenBotAllowedList {
                if (failList) throw IOException("offline")
                return AidenBotAllowedList(botId = botId, entries = listOf(entry), nextCursor = null)
            }

            override suspend fun remove(botId: String, id: String): AidenBotAllowedList {
                if (failRemove) throw IOException("offline")
                return AidenBotAllowedList(botId = botId, entries = emptyList(), nextCursor = null)
            }
        }
        val controller = AidenBotAllowedController("bot-1", transport)
        controller.load()
        assertEquals(AidenBotAllowedError.LOAD_FAILED, controller.state.value.errorKind)
        assertNotNull(controller.state.value.error)

        failList = false
        failRemove = true
        controller.load()
        assertNull(controller.state.value.errorKind)
        controller.remove("rule-1")
        assertEquals(AidenBotAllowedError.REMOVE_FAILED, controller.state.value.errorKind)
        assertNotNull(controller.state.value.error)
    }

    @Test
    fun profileGlanceActionsOrderChatVoiceAndPauseResume() {
        assertEquals(
            listOf(AidenBotGlanceAction.CHAT, AidenBotGlanceAction.VOICE, AidenBotGlanceAction.PAUSE),
            AidenBotProfileGlance.actions(offersVoice = true, canPause = true, paused = false)
        )
        assertEquals(
            listOf(AidenBotGlanceAction.CHAT, AidenBotGlanceAction.RESUME),
            AidenBotProfileGlance.actions(offersVoice = false, canPause = true, paused = true)
        )
    }
}
