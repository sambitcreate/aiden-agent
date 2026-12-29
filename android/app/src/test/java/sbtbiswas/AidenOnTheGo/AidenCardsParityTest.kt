package sbtbiswas.AidenOnTheGo

import androidx.lifecycle.ViewModelStore
import androidx.lifecycle.viewModelScope
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.Job
import kotlinx.coroutines.MainCoroutineDispatcher
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.job
import kotlinx.coroutines.joinAll
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.setMain
import kotlinx.coroutines.withTimeout
import kotlinx.serialization.encodeToString
import kotlinx.serialization.json.Json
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
import sbtbiswas.AidenOnTheGo.config.AidenPalette
import sbtbiswas.AidenOnTheGo.config.AidenThemeCatalog
import sbtbiswas.AidenOnTheGo.config.AidenThemePresetID
import sbtbiswas.AidenOnTheGo.features.chat.AidenHtmlFileLink
import sbtbiswas.AidenOnTheGo.features.chat.AidenRunChangedFile
import sbtbiswas.AidenOnTheGo.features.chat.AidenRunChanges
import sbtbiswas.AidenOnTheGo.features.remote.AidenConnectionState
import sbtbiswas.AidenOnTheGo.features.remote.AidenRemoteCoordinator
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxApprovalChoice
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxPrompts
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxPromptAccess
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxPromptCardState
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxPromptCopy
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenWorkspaceHomeViewModel
import sbtbiswas.AidenOnTheGo.models.AidenAgentStep
import sbtbiswas.AidenOnTheGo.models.AidenAgentStepStatus
import sbtbiswas.AidenOnTheGo.models.AidenApprovalCard
import sbtbiswas.AidenOnTheGo.models.AidenApprovalCardButton
import sbtbiswas.AidenOnTheGo.models.AidenApprovalCardKind
import sbtbiswas.AidenOnTheGo.models.AidenApprovalCardMac
import sbtbiswas.AidenOnTheGo.models.AidenApprovalCardText
import sbtbiswas.AidenOnTheGo.models.AidenApprovalCardTextFormat
import sbtbiswas.AidenOnTheGo.models.AidenApprovalDecision
import sbtbiswas.AidenOnTheGo.models.AidenApprovalScope
import sbtbiswas.AidenOnTheGo.models.AidenChatSummary
import sbtbiswas.AidenOnTheGo.models.AidenChatSummaryActivity
import sbtbiswas.AidenOnTheGo.models.AidenGenerationTimeline
import sbtbiswas.AidenOnTheGo.models.AidenGenerationTimelineStatus
import sbtbiswas.AidenOnTheGo.models.AidenPairingExchange
import sbtbiswas.AidenOnTheGo.models.AidenProducedFile
import sbtbiswas.AidenOnTheGo.models.AidenQuestionAnswerDraft
import sbtbiswas.AidenOnTheGo.models.AidenRemoteQuestion
import sbtbiswas.AidenOnTheGo.models.AidenRemoteQuestionOption
import sbtbiswas.AidenOnTheGo.models.AidenRemoteRunQuestion
import sbtbiswas.AidenOnTheGo.models.AidenServer
import sbtbiswas.AidenOnTheGo.models.AidenServerHost
import sbtbiswas.AidenOnTheGo.models.AidenUsageSummary
import sbtbiswas.AidenOnTheGo.models.AidenUsageTokens
import sbtbiswas.AidenOnTheGo.models.AidenUsageTotals
import sbtbiswas.AidenOnTheGo.models.AidenWorkspaceFileLink
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteRunApproval
import sbtbiswas.AidenOnTheGo.persistence.AidenChatCache
import sbtbiswas.AidenOnTheGo.persistence.AidenInstallationStore
import sbtbiswas.AidenOnTheGo.protocol.AidenCurrentRunPrompt
import sbtbiswas.AidenOnTheGo.protocol.AidenRemoteCapability
import java.io.File
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import kotlin.coroutines.CoroutineContext

private val PROMPT_DEFAULT_CAPABILITIES = listOf(
    AidenRemoteCapability.SERVER_READ,
    AidenRemoteCapability.WORKSPACE_READ,
    AidenRemoteCapability.CHAT_READ,
    AidenRemoteCapability.CHAT_WRITE,
    AidenRemoteCapability.APPROVAL_RESPOND,
    AidenRemoteCapability.QUESTIONS_RESPOND,
    AidenRemoteCapability.RUNS_OBSERVE,
    AidenRemoteCapability.RUNS_CONTROL,
    AidenRemoteCapability.RUNS_PROMPT_SNAPSHOT
)

/** Phase 1 Worker 7 parity checks: HTML written-file links, contrast-safe statuses and Inbox prompts. */
@OptIn(ExperimentalCoroutinesApi::class)
class AidenCardsParityTest {
    @get:Rule
    val tempFolder = TemporaryFolder()

    private val json = Json { ignoreUnknownKeys = true; encodeDefaults = true; explicitNulls = false }
    private val promptCopy = AidenInboxPromptCopy(
        questionFallback = "Aiden has a question",
        reviewOnly = "This paired device can review approvals but cannot respond.",
        scheduleWriteRequired = "Schedule write access is required to approve this task.",
        taskOnComputer = "This task must be approved on your paired computer.",
        allowOnComputer = "Allow this on your computer. You can deny it here.",
        cancel = "Cancel",
        deny = "Deny",
        approveTask = "Approve task",
        allowOnce = "Allow once",
        thisChat = "This chat",
        always = "Always",
        denied = "Denied",
        allowedOnce = "Allowed once",
        allowedInThisChat = "Allowed in this chat",
        alwaysAllowedInThisWorkspace = "Always allowed in this workspace",
        answeredReplyFormat = "Answered: %1\$s",
        answerFailed = "Your answer wasn’t sent. Try again.",
        replyFailed = "Your reply wasn’t sent. Try again."
    )
    // HTML file written/edited link helper

    @Test
    fun htmlPathValidationAcceptsOnlySafeWorkspaceHtmlFiles() {
        assertEquals("report.html", AidenHtmlFileLink.validatedHtmlPath("report.html"))
        assertEquals("site/report.HTM", AidenHtmlFileLink.validatedHtmlPath("site/report.HTM"))
        assertEquals("site/index.html", AidenHtmlFileLink.validatedHtmlPath("./site/index.html"))
        assertEquals("site/my page.html", AidenHtmlFileLink.validatedHtmlPath("site/my page.html"))
        assertEquals("site/my page.html", AidenHtmlFileLink.validatedHtmlPath("site/my%20page.html"))
        assertEquals("deep/a/b/page.htm", AidenHtmlFileLink.validatedHtmlPath("deep/a/b/page.htm"))
        assertTrue(AidenHtmlFileLink.isHtmlPath("site/index.html"))

        val rejected = listOf(
            "",
            ".",
            "..",
            "../secret.html",
            "./../secret.html",
            "./%2e%2e/secret.html",
            "/etc/passwd.html",
            "~/secret.html",
            "C:/secret.html",
            "file:///secret.html",
            "https://example.com/page.html",
            "site//report.html",
            "site/./report.html",
            "site/report.html?x=1",
            "site/report.html#fragment",
            "site\\report.html",
            "site/report.txt",
            "site/report",
            "site/report.",
            ".html",
            "site/.html",
            "site/%ZZ.html",
            "site/report\u0000.html",
            "site/report\n.html",
            "site/" + "a".repeat(250) + ".html",
            (1..22).joinToString("/") { "d$it" } + "/page.html"
        )
        rejected.forEach { raw ->
            assertNull("should reject '$raw'", AidenHtmlFileLink.validatedHtmlPath(raw))
            assertFalse("should not be html '$raw'", AidenHtmlFileLink.isHtmlPath(raw))
        }
    }

    @Test
    fun htmlReferenceUsesTheWorkspaceLinkEncodingAndRefusesUnsafePaths() {
        val reference = AidenHtmlFileLink.reference("site/my report.html")
        assertEquals("./site/my%20report.html", reference)
        assertEquals("site/my report.html", AidenWorkspaceFileLink.path(requireNotNull(reference)))

        val plain = AidenHtmlFileLink.reference("site/report.html")
        assertEquals("./site/report.html", plain)
        assertEquals("site/report.html", AidenWorkspaceFileLink.path(requireNotNull(plain)))

        assertNull(AidenHtmlFileLink.reference("../secret.html"))
        assertNull(AidenHtmlFileLink.reference("site/notes.md"))
        assertEquals("report.html", AidenHtmlFileLink.fileName("site/report.html"))
    }

    @Test
    fun htmlDetectionFindsWrittenAndEditedFilesInProducedFilesStepsAndRunChanges() {
        val written = AidenProducedFile("site/report.html", "written", 420)
        val edited = AidenProducedFile("site/index.htm", "edited", 12)
        val notes = AidenProducedFile("site/notes.md", "written", 12)
        val traversal = AidenProducedFile("../escape.html", "written", 12)

        assertEquals("site/report.html", AidenHtmlFileLink.fromProducedFile(written, "write_file"))
        assertEquals("site/index.htm", AidenHtmlFileLink.fromProducedFile(edited, "edit_file"))
        assertNull(AidenHtmlFileLink.fromProducedFile(written, "edit_file"))
        assertNull(AidenHtmlFileLink.fromProducedFile(notes, "write_file"))
        assertNull(AidenHtmlFileLink.fromProducedFile(traversal, null))
        assertNull(AidenHtmlFileLink.fromProducedFile(written.copy(operation = "deleted"), null))
        assertEquals("site/report.html", AidenHtmlFileLink.fromProducedFile(written))

        val writtenStep = step(
            id = "tool-1",
            toolName = "write_file",
            status = AidenAgentStepStatus.COMPLETED,
            producedFile = written
        )
        val targetOnly = step(
            id = "tool-2",
            toolName = "edit_file",
            status = AidenAgentStepStatus.COMPLETED,
            target = "docs/preview.HTML"
        )
        val pending = step(
            id = "tool-3",
            toolName = "write_file",
            status = AidenAgentStepStatus.RUNNING,
            producedFile = AidenProducedFile("draft.html", "written", 1)
        )
        val failed = step(
            id = "tool-4",
            toolName = "edit_file",
            status = AidenAgentStepStatus.FAILED,
            target = "failed.html"
        )
        val command = step(
            id = "tool-5",
            toolName = "run_command",
            status = AidenAgentStepStatus.COMPLETED,
            target = "command.html"
        )
        assertEquals("site/report.html", AidenHtmlFileLink.fromStep(writtenStep))
        assertEquals("docs/preview.HTML", AidenHtmlFileLink.fromStep(targetOnly))
        assertNull(AidenHtmlFileLink.fromStep(pending))
        assertNull(AidenHtmlFileLink.fromStep(failed))
        assertNull(AidenHtmlFileLink.fromStep(command))

        val timeline = AidenGenerationTimeline(
            version = 3,
            generationId = "gen-1",
            status = AidenGenerationTimelineStatus.COMPLETED,
            startedAt = 0.0,
            steps = listOf(
                writtenStep,
                targetOnly,
                step(id = "tool-6", toolName = "write_file", status = AidenAgentStepStatus.COMPLETED, producedFile = written),
                step(id = "tool-7", toolName = "write_file", status = AidenAgentStepStatus.COMPLETED, producedFile = notes)
            )
        )
        assertEquals(listOf("site/report.html", "docs/preview.HTML"), AidenHtmlFileLink.fromTimeline(timeline))
        assertEquals(emptyList<String>(), AidenHtmlFileLink.fromTimeline(null))

        val changes = AidenRunChanges(
            listOf(
                AidenRunChangedFile("site/report.html", 3, 1),
                AidenRunChangedFile("src/main.kt", 8, 0),
                AidenRunChangedFile("site/report.html", 2, 0),
                AidenRunChangedFile("docs/page.htm", 1, 0),
                AidenRunChangedFile("../secret.html", 1, 0)
            )
        )
        assertEquals("docs/page.htm", AidenHtmlFileLink.fromRunChange(changes.files[3]))
        assertNull(AidenHtmlFileLink.fromRunChange(changes.files[1]))
        assertNull(AidenHtmlFileLink.fromRunChange(changes.files[4]))
        assertEquals(listOf("site/report.html", "docs/page.htm"), AidenHtmlFileLink.fromRunChanges(changes))
        assertEquals(emptyList<String>(), AidenHtmlFileLink.fromRunChanges(null))
    }

    private fun step(
        id: String,
        toolName: String,
        status: AidenAgentStepStatus,
        target: String? = null,
        producedFile: AidenProducedFile? = null
    ) = AidenAgentStep(
        id = id,
        order = 0,
        kind = AidenAgentStep.Kind.TOOL,
        toolName = toolName,
        status = status,
        startedAt = 0.0,
        updatedAt = 0.0,
        target = target,
        producedFile = producedFile
    )

    // Contrast-safe status ink

    @Test
    fun statusTextOnTintedChipsPassesWcagAaInEveryFixedPaletteAndMode() {
        val presets = AidenThemePresetID.entries.filterNot { it.isDynamic }
        assertEquals(10, presets.size)

        for (preset in presets) {
            for (isDark in listOf(false, true)) {
                val palette = AidenThemeCatalog.palette(preset, isDark)
                val surfaces = listOf("raised" to palette.raisedHex, "canvas" to palette.canvasHex)
                val statuses = listOf(
                    Triple("warning", palette.warningHex, palette.warningTextHex),
                    Triple("danger", palette.dangerHex, palette.dangerTextHex),
                    Triple("success", palette.successHex, palette.successTextHex),
                    Triple("accent", palette.accentHex, palette.accentTextHex)
                )
                assertEquals(palette.warningText, AidenPalette.hexToColor(palette.warningTextHex))
                assertEquals(palette.dangerText, AidenPalette.hexToColor(palette.dangerTextHex))
                assertEquals(palette.successText, AidenPalette.hexToColor(palette.successTextHex))
                assertEquals(palette.accentText, AidenPalette.hexToColor(palette.accentTextHex))
                for ((surfaceName, surfaceHex) in surfaces) {
                    for ((statusName, statusHex, inkHex) in statuses) {
                        val tintedHex = AidenPalette.mixHex(surfaceHex, statusHex, AidenPalette.StatusChipFillOpacity)
                        val ratio = AidenPalette.contrastRatio(inkHex, tintedHex)
                        assertTrue(
                            "$preset dark=$isDark $statusName on $surfaceName tinted chip was $ratio",
                            ratio >= AidenPalette.MinimumTextContrast
                        )
                        val plainRatio = AidenPalette.contrastRatio(inkHex, surfaceHex)
                        assertTrue(
                            "$preset dark=$isDark $statusName on $surfaceName was $plainRatio",
                            plainRatio >= AidenPalette.MinimumTextContrast
                        )
                    }
                }
            }
        }
    }

    @Test
    fun lightModeDeepensTooBrightStatusHuesWhileDarkModeKeepsThemLegible() {
        val graphiteLight = AidenThemeCatalog.palette(AidenThemePresetID.GRAPHITE, isDark = false)
        val rawTinted = AidenPalette.mixHex(
            graphiteLight.raisedHex,
            graphiteLight.warningHex,
            AidenPalette.StatusChipFillOpacity
        )
        assertTrue(
            "Graphite light warning is expected to need deepening",
            AidenPalette.contrastRatio(graphiteLight.warningHex, rawTinted) < AidenPalette.MinimumTextContrast
        )
        val ink = graphiteLight.warningTextHex
        assertTrue(AidenPalette.contrastRatio(ink, rawTinted) >= AidenPalette.MinimumTextContrast)
        val rawCanvasTinted = AidenPalette.mixHex(
            graphiteLight.canvasHex,
            graphiteLight.warningHex,
            AidenPalette.StatusChipFillOpacity
        )
        assertTrue(AidenPalette.contrastRatio(ink, rawCanvasTinted) >= AidenPalette.MinimumTextContrast)

        // Dark mode keeps the precomputed warning token legible on its tint too.
        val graphiteDark = AidenThemeCatalog.palette(AidenThemePresetID.GRAPHITE, isDark = true)
        val darkTinted = AidenPalette.mixHex(
            graphiteDark.raisedHex,
            graphiteDark.warningHex,
            AidenPalette.StatusChipFillOpacity
        )
        assertTrue(AidenPalette.contrastRatio(graphiteDark.warningTextHex, darkTinted) >= AidenPalette.MinimumTextContrast)
    }

    // Inline Inbox prompt card state models

    @Test
    fun approvalPromptKeepsDenyFirstThenBroaderAllowsBeforeTheOneTimeAllow() {
        val state = AidenInboxPrompts.approval(
            runApproval(
                summary = "Run command: rm -rf build",
                toolName = "run_command",
                scopes = listOf(AidenApprovalScope.ONCE, AidenApprovalScope.CHAT, AidenApprovalScope.ALWAYS)
            ),
            copy = promptCopy
        )
        assertEquals("Run command: rm -rf build", state.headline)
        assertTrue(state.asksApproval)
        assertTrue(state.canRespond)
        assertNull(state.note)
        assertNull(state.command)

        val deny = requireNotNull(state.deny)
        assertEquals("Deny", deny.label)
        assertEquals(AidenApprovalDecision.DENY, deny.decision)
        assertEquals(AidenApprovalScope.ONCE, deny.scope)
        assertEquals("Denied", deny.answered)

        assertEquals(listOf("Always", "Allow once"), state.inlineAllows.map { it.label })
        assertEquals(listOf("This chat"), state.moreAllows.map { it.label })
        assertEquals("allow:once", state.primaryChoiceId)
        assertEquals(listOf("deny:once", "allow:always", "allow:once"), state.inlineChoices.map { it.id })
        assertEquals(AidenApprovalDecision.ALLOW, state.inlineAllows.last().decision)
        assertEquals("Allowed once", state.inlineAllows.last().answered)
        assertNotNull(state.moreAllows.single().detail)
    }

    @Test
    fun approvalPromptRespectsAccessScopeAndDenyOnlyLimits() {
        val onceOnly = AidenInboxPrompts.approval(
            runApproval(scopes = listOf(AidenApprovalScope.ONCE)),
            copy = promptCopy
        )
        assertEquals(listOf("Allow once"), onceOnly.inlineAllows.map { it.label })
        assertTrue(onceOnly.moreAllows.isEmpty())

        val denyOnly = AidenInboxPrompts.approval(
            runApproval(toolName = "run_command", canAllow = false, scopes = null),
            copy = promptCopy
        )
        assertNotNull(denyOnly.deny)
        assertTrue(denyOnly.inlineAllows.isEmpty())
        assertTrue(denyOnly.moreAllows.isEmpty())
        assertEquals("Allow this on your computer. You can deny it here.", denyOnly.note)

        val scheduledDenyOnly = AidenInboxPrompts.approval(
            runApproval(toolName = "schedule_task", canAllow = false, scopes = null),
            copy = promptCopy
        )
        assertEquals("Cancel", scheduledDenyOnly.deny?.label)
        assertEquals("This task must be approved on your paired computer.", scheduledDenyOnly.note)

        val noResponse = AidenInboxPrompts.approval(
            runApproval(),
            access = AidenInboxPromptAccess(canRespondToApprovals = false),
            copy = promptCopy
        )
        assertNull(noResponse.deny)
        assertTrue(noResponse.inlineChoices.isEmpty())
        assertFalse(noResponse.canRespond)
        assertEquals("This paired device can review approvals but cannot respond.", noResponse.note)

        val noScheduleWrite = AidenInboxPrompts.approval(
            runApproval(toolName = "schedule_task"),
            access = AidenInboxPromptAccess(canWriteSchedules = false),
            copy = promptCopy
        )
        assertNotNull(noScheduleWrite.deny)
        assertTrue(noScheduleWrite.inlineAllows.isEmpty())
        assertEquals("Schedule write access is required to approve this task.", noScheduleWrite.note)
    }

    @Test
    fun approvalPromptUsesTypedCardWordsCommandAndSendableScopes() {
        val card = AidenApprovalCard(
            kind = AidenApprovalCardKind.MAC,
            mac = AidenApprovalCardMac.SHELL,
            title = "Run a shell command?",
            arguments = emptyList(),
            body = AidenApprovalCardText(AidenApprovalCardTextFormat.COMMAND, "ls -la"),
            previous = null,
            rows = null,
            notes = null,
            buttons = listOf(
                AidenApprovalCardButton("Deny", AidenApprovalDecision.DENY, null, "Denied"),
                AidenApprovalCardButton("Allow in this workspace", AidenApprovalDecision.ALLOW, AidenApprovalScope.ALWAYS, "Always allowed in this workspace"),
                AidenApprovalCardButton("Allow once", AidenApprovalDecision.ALLOW, null, "Allowed once")
            ),
            allowOnMac = null,
            explanation = "Lists the files in this folder"
        )
        val state = AidenInboxPrompts.approval(
            runApproval(
                summary = "run: ls -la",
                toolName = "run_command",
                canAllow = true,
                scopes = listOf(AidenApprovalScope.ONCE, AidenApprovalScope.ALWAYS),
                card = card
            ),
            copy = promptCopy
        )
        assertEquals("Lists the files in this folder", state.headline)
        assertEquals("ls -la", state.command)
        assertEquals(listOf("Always", "Allow once"), state.inlineAllows.map { it.label })
        assertEquals("Allow in this workspace", state.inlineAllows.first().fullLabel)
        assertEquals("always", state.inlineAllows.first().scope.wireName)
        assertEquals("Allow in this workspace", state.inlineAllows.first().accessibilityLabel.substringAfter(", ").substringBefore(", "))
        assertTrue(state.moreAllows.isEmpty())

        val readOnlyCard = card.copy(
            buttons = listOf(AidenApprovalCardButton("Deny", AidenApprovalDecision.DENY, null, "Denied")),
            allowOnMac = "Allow it on your Mac."
        )
        val readOnly = AidenInboxPrompts.approval(
            runApproval(toolName = "run_command", canAllow = false, scopes = null, card = readOnlyCard),
            copy = promptCopy
        )
        assertEquals("Allow it on your Mac.", readOnly.note)
        assertNotNull(readOnly.deny)
        assertTrue(readOnly.inlineAllows.isEmpty())
    }

    @Test
    fun questionPromptOffersQuickRepliesOnlyForASingleNonMultiQuestion() {
        val recommended = AidenRemoteQuestionOption("Postgres (Recommended)", "Relational database")
        val other = AidenRemoteQuestionOption("SQLite", "A local file")
        val single = AidenRemoteRunQuestion(
            promptId = "q-1",
            questions = listOf(
                AidenRemoteQuestion(question = "Which database?", header = "Storage", multiSelect = false, options = listOf(recommended, other))
            ),
            toolCallId = "call-1",
            expiresAt = null
        )
        val state = AidenInboxPrompts.question(single, copy = promptCopy)
        assertEquals("Which database?", state.headline)
        assertFalse(state.asksApproval)
        assertTrue(state.canRespond)
        assertFalse(state.offersReplyInChat)
        assertEquals(listOf("Postgres", "SQLite"), state.replies.map { it.text })
        assertEquals(listOf("Postgres (Recommended)", "SQLite"), state.replies.map { it.answer })
        assertEquals(listOf(true, false), state.replies.map { it.isRecommended })
        assertEquals(AidenQuestionAnswerDraft.recommendedLabel("Postgres (Recommended)").first, state.replies.first().text)

        val multi = single.copy(
            questions = listOf(
                AidenRemoteQuestion("Which steps?", "Steps", multiSelect = true, options = listOf(recommended, other))
            )
        )
        val multiState = AidenInboxPrompts.question(multi, copy = promptCopy)
        assertTrue(multiState.replies.isEmpty())
        assertTrue(multiState.offersReplyInChat)

        val readOnly = AidenInboxPrompts.question(single, canRespond = false, copy = promptCopy)
        assertTrue(readOnly.replies.isEmpty())
        assertFalse(readOnly.canRespond)
        assertFalse(readOnly.offersReplyInChat)
        assertTrue(readOnly.saysAnswerOnComputer)

        val tooMany = single.copy(
            questions = listOf(
                AidenRemoteQuestion(
                    "Pick one", "Choice", multiSelect = false,
                    options = (1..5).map { AidenRemoteQuestionOption("Option $it", "detail") }
                )
            )
        )
        assertTrue(AidenInboxPrompts.question(tooMany, copy = promptCopy).replies.isEmpty())
        assertTrue(AidenInboxPrompts.question(tooMany, copy = promptCopy).offersReplyInChat)

        val twoQuestions = single.copy(questions = single.questions + single.questions.first())
        assertTrue(AidenInboxPrompts.question(twoQuestions, copy = promptCopy).replies.isEmpty())

        val empty = single.copy(questions = emptyList())
        assertEquals("Aiden has a question", AidenInboxPrompts.question(empty, copy = promptCopy).headline)
        assertTrue(AidenInboxPrompts.question(empty, copy = promptCopy).replies.isEmpty())
        assertTrue(AidenInboxPrompts.question(empty, copy = promptCopy).offersReplyInChat)
    }

    @Test
    fun currentRunPromptMapsApprovalsBeforeQuestionsAndIdleSnapshotsHaveNothing() {
        val approval = runApproval(summary = "Run tests", toolName = "run_command")
        val question = AidenRemoteRunQuestion(
            promptId = "q-1",
            questions = listOf(
                AidenRemoteQuestion("Continue?", "Next", multiSelect = false, options = listOf(
                    AidenRemoteQuestionOption("Yes", "continue"),
                    AidenRemoteQuestionOption("No", "stop")
                ))
            ),
            toolCallId = "call-2",
            expiresAt = null
        )
        val waiting = AidenCurrentRunPrompt(
            protocolVersion = 1,
            chatId = "chat-1",
            runId = "run-1",
            state = "needs_approval",
            approvals = listOf(approval),
            questions = listOf(question)
        )
        val mapped = AidenInboxPrompts.fromCurrentRunPrompt(waiting, copy = promptCopy)
        assertTrue(mapped is AidenInboxPromptCardState.Approval)
        assertEquals("Run tests", mapped?.headline)

        val questionOnly = waiting.copy(state = "needs_input", approvals = emptyList())
        val mappedQuestion = AidenInboxPrompts.fromCurrentRunPrompt(questionOnly, copy = promptCopy)
        assertTrue(mappedQuestion is AidenInboxPromptCardState.Question)
        assertEquals("Continue?", mappedQuestion?.headline)

        val noQuestions = AidenInboxPrompts.fromCurrentRunPrompt(
            questionOnly,
            access = AidenInboxPromptAccess(canRespondToQuestions = false),
            copy = promptCopy
        )
        assertTrue(noQuestions is AidenInboxPromptCardState.Question)
        assertFalse((noQuestions as AidenInboxPromptCardState.Question).canRespond)
        assertTrue(noQuestions.saysAnswerOnComputer)

        val idle = questionOnly.copy(runId = null, state = null, questions = emptyList())
        assertNull(AidenInboxPrompts.fromCurrentRunPrompt(idle, copy = promptCopy))

        val answering = AidenInboxPromptCardState.Answering("Allowed once", asksApproval = true)
        assertEquals("Allowed once", answering.headline)
        val answered = AidenInboxPromptCardState.Answered("Denied", asksApproval = false)
        assertEquals("Denied", answered.headline)
        assertTrue(AidenInboxPromptCardState.Loading(asksApproval = true).asksApproval)
        assertEquals("", AidenInboxPromptCardState.Unavailable(asksApproval = false).headline)
    }

    @Test
    fun approvalChoiceSpokenLabelStartsWithTheVisibleLabel() {
        val choice = AidenInboxApprovalChoice(
            id = "allow:always",
            label = "Always",
            fullLabel = "Allow in this workspace",
            detail = "This exact command in this workspace",
            decision = AidenApprovalDecision.ALLOW,
            scope = AidenApprovalScope.ALWAYS,
            answered = "Always allowed in this workspace"
        )
        assertTrue(choice.accessibilityLabel.startsWith("Always"))
        assertTrue(choice.accessibilityLabel.contains("Allow in this workspace"))
        assertTrue(choice.accessibilityLabel.contains("This exact command in this workspace"))
    }

    // Inline Inbox prompt loading, answer transitions and month Usage selection

    @Test
    fun viewModelLoadsInlinePromptsOnlyForNeedsYouRowsWithLocalizedCopy() {
        val desk = PromptDesk()
        desk.page = listOf(
            promptSummary("chat_a", rowState = "needs_approval"),
            promptSummary("chat_b", rowState = "needs_input"),
            promptSummary("chat_c", rowState = "working"),
            promptSummary("chat_d")
        )
        desk.promptPayloads = mapOf(
            "chat_a" to approvalPromptJson("chat_a"),
            "chat_b" to questionPromptJson("chat_b")
        )
        promptScenario(desk) {
            connected()
            waitFor("inline prompts loaded") {
                home.inlinePrompts.value["chat_a"] is AidenInboxPromptCardState.Approval &&
                    home.inlinePrompts.value["chat_b"] is AidenInboxPromptCardState.Question
            }
            assertEquals(setOf("chat_a", "chat_b"), desk.promptRequests.toSet())
            assertFalse(home.inlinePrompts.value.containsKey("chat_c"))
            assertFalse(home.inlinePrompts.value.containsKey("chat_d"))

            val approval = home.inlinePrompts.value["chat_a"] as AidenInboxPromptCardState.Approval
            assertEquals("Run tests", approval.headline)
            assertEquals(listOf("Always", "Allow once"), approval.inlineAllows.map { it.label })
            assertEquals("Always allowed in this workspace", approval.inlineAllows.first().answered)
            assertNotNull(approval.deny)
            assertEquals("Denied", approval.deny?.answered)

            val question = home.inlinePrompts.value["chat_b"] as AidenInboxPromptCardState.Question
            assertEquals("Which database?", question.headline)
            assertEquals(listOf("Postgres", "SQLite"), question.replies.map { it.text })
            assertEquals(listOf("Postgres", "SQLite"), question.replies.map { it.answer })
            assertTrue(question.canRespond)
        }
    }

    @Test
    fun inlinePromptsAreSkippedWithoutRunObserveAccessAndFallBackWhenUnsupported() {
        val noGrantDesk = PromptDesk(
            capabilities = PROMPT_DEFAULT_CAPABILITIES - AidenRemoteCapability.RUNS_OBSERVE
        )
        noGrantDesk.page = listOf(promptSummary("chat_a", rowState = "needs_approval"))
        noGrantDesk.promptPayloads = mapOf("chat_a" to approvalPromptJson("chat_a"))
        promptScenario(noGrantDesk) {
            connected()
            waitFor("prompts settle empty") { !home.isLoading.value }
            assertTrue("no prompt read without runs:observe", noGrantDesk.promptRequests.isEmpty())
            assertTrue(home.inlinePrompts.value.isEmpty())
        }

        val unsupportedDesk = PromptDesk()
        unsupportedDesk.page = listOf(promptSummary("chat_a", rowState = "needs_approval"))
        unsupportedDesk.promptErrorStatus = 403
        promptScenario(unsupportedDesk) {
            connected()
            waitFor("prompt falls back") {
                home.inlinePrompts.value["chat_a"] is AidenInboxPromptCardState.Unavailable
            }
            assertEquals(1, unsupportedDesk.promptRequests.size)
            assertTrue(
                (home.inlinePrompts.value["chat_a"] as AidenInboxPromptCardState.Unavailable).asksApproval
            )
        }
    }

    @Test
    fun inlineApprovalAndQuestionAnswersSendAndRefreshTheInbox() {
        val desk = PromptDesk()
        desk.page = listOf(
            promptSummary("chat_a", rowState = "needs_approval"),
            promptSummary("chat_b", rowState = "needs_input")
        )
        desk.promptPayloads = mapOf(
            "chat_a" to approvalPromptJson("chat_a"),
            "chat_b" to questionPromptJson("chat_b")
        )
        promptScenario(desk) {
            connected()
            waitFor("inline prompts loaded") {
                home.inlinePrompts.value["chat_a"] is AidenInboxPromptCardState.Approval &&
                    home.inlinePrompts.value["chat_b"] is AidenInboxPromptCardState.Question
            }
            val approval = home.inlinePrompts.value["chat_a"] as AidenInboxPromptCardState.Approval
            val allowOnce = approval.inlineAllows.last { it.scope == AidenApprovalScope.ONCE }
            val hold = CountDownLatch(1)
            desk.holdApproval = hold
            val summariesBefore = desk.summaryRequests.get()
            home.respondToInboxApproval("chat_a", allowOnce)
            waitFor("approval request sent") { desk.approvalBodies.size == 1 }
            assertTrue(home.inlinePrompts.value["chat_a"] is AidenInboxPromptCardState.Answering)
            hold.countDown()
            waitFor("approval answered") {
                home.inlinePrompts.value["chat_a"] is AidenInboxPromptCardState.Answered
            }
            assertEquals(
                "Allowed once",
                (home.inlinePrompts.value["chat_a"] as AidenInboxPromptCardState.Answered).line
            )
            val approvalBody = desk.approvalBodies.single()
            assertTrue(approvalBody.contains("\"decision\":\"allow\""))
            waitFor("inbox refreshed after approval") { desk.summaryRequests.get() > summariesBefore }

            val question = home.inlinePrompts.value["chat_b"] as AidenInboxPromptCardState.Question
            val reply = question.replies.first()
            home.respondToInboxQuestion("chat_b", reply)
            waitFor("question answered") {
                home.inlinePrompts.value["chat_b"] is AidenInboxPromptCardState.Answered
            }
            assertEquals(
                "Answered: Postgres",
                (home.inlinePrompts.value["chat_b"] as AidenInboxPromptCardState.Answered).line
            )
            assertTrue(desk.questionBodies.single().contains("\"answer\":\"Postgres\""))
            waitFor("inbox refreshed after question") {
                desk.summaryRequests.get() > summariesBefore + 1
            }
        }
    }

    @Test
    fun inlineApprovalAnswerFailureRestoresTheCardWithWhy() {
        val desk = PromptDesk()
        desk.page = listOf(promptSummary("chat_a", rowState = "needs_approval"))
        desk.promptPayloads = mapOf("chat_a" to approvalPromptJson("chat_a"))
        desk.approvalResponseStatus = 500
        promptScenario(desk) {
            connected()
            waitFor("inline approval loaded") {
                home.inlinePrompts.value["chat_a"] is AidenInboxPromptCardState.Approval
            }
            val approval = home.inlinePrompts.value["chat_a"] as AidenInboxPromptCardState.Approval
            home.respondToInboxApproval("chat_a", requireNotNull(approval.deny))
            waitFor("approval failure restored") {
                val state = home.inlinePrompts.value["chat_a"]
                state is AidenInboxPromptCardState.Approval && state.failure != null
            }
            val restored = home.inlinePrompts.value["chat_a"] as AidenInboxPromptCardState.Approval
            assertEquals(promptCopy.answerFailed, restored.failure)
            assertEquals(approval.headline, restored.headline)
        }
    }

    @Test
    fun inlinePromptsFallBackToRunEventsOnPreRev74HostsAndHttp413Snapshots() {
        val legacyDesk = PromptDesk(
            capabilities = PROMPT_DEFAULT_CAPABILITIES - AidenRemoteCapability.RUNS_PROMPT_SNAPSHOT
        )
        legacyDesk.page = listOf(
            promptSummary("chat_a", rowState = "needs_approval"),
            promptSummary("chat_b", rowState = "needs_input")
        )
        legacyDesk.runEventFeeds = mapOf(
            "chat_a" to approvalEventFeed("chat_a"),
            "chat_b" to questionEventFeed("chat_b")
        )
        promptScenario(legacyDesk) {
            connected()
            waitFor("legacy run-event prompts loaded") {
                home.inlinePrompts.value["chat_a"] is AidenInboxPromptCardState.Approval &&
                    home.inlinePrompts.value["chat_b"] is AidenInboxPromptCardState.Question
            }
            assertTrue("pre-rev-74 hosts never request the snapshot route", legacyDesk.promptRequests.isEmpty())
            assertEquals(setOf("chat_a", "chat_b"), legacyDesk.runEventRequests.toSet())
            assertEquals(
                "Run tests",
                (home.inlinePrompts.value["chat_a"] as AidenInboxPromptCardState.Approval).headline
            )
            assertEquals(
                "Which database?",
                (home.inlinePrompts.value["chat_b"] as AidenInboxPromptCardState.Question).headline
            )
        }

        val oversizedDesk = PromptDesk()
        oversizedDesk.page = listOf(promptSummary("chat_a", rowState = "needs_approval"))
        oversizedDesk.promptErrorStatus = 413
        oversizedDesk.runEventFeeds = mapOf("chat_a" to approvalEventFeed("chat_a"))
        promptScenario(oversizedDesk) {
            connected()
            waitFor("HTTP 413 snapshot falls back to run events") {
                home.inlinePrompts.value["chat_a"] is AidenInboxPromptCardState.Approval
            }
            assertEquals(listOf("chat_a"), oversizedDesk.promptRequests.toList())
            assertEquals(listOf("chat_a"), oversizedDesk.runEventRequests.toList())
            assertEquals(
                "Run tests",
                (home.inlinePrompts.value["chat_a"] as AidenInboxPromptCardState.Approval).headline
            )
        }
    }

    @Test
    fun workspaceUsageAsksForMonthOnRev71AndFallsBackTo30DaysOn400() {
        val desk = PromptDesk()
        desk.usageMonthRefuses = true
        promptScenario(desk) {
            waitFor("usage fallback loaded") { home.usage.value?.range == "30d" }
            assertEquals(listOf("month", "30d"), desk.usageRanges.toList())
        }
    }

    private fun promptSummary(
        id: String,
        rowState: String? = null
    ): AidenChatSummary {
        val active = rowState != null
        val updated = java.time.Instant.parse("2026-09-01T12:01:00Z")
        return AidenChatSummary(
            id = id,
            workspaceId = "workspace-1",
            title = "Chat $id",
            titlePending = false,
            createdAt = java.time.Instant.parse("2026-09-01T12:00:00Z"),
            updatedAt = updated,
            revision = "rev_" + "A".repeat(43),
            activity = if (active) AidenChatSummaryActivity.ACTIVE else AidenChatSummaryActivity.IDLE,
            rowStateWire = rowState,
            attentionSince = if (active) updated else null
        )
    }

    private fun approvalPromptJson(
        chatId: String,
        runId: String = "run-$chatId",
        approvalId: String = "approval-1"
    ): String = """{"protocolVersion":1,"chatId":"$chatId","runId":"$runId","state":"needs_approval","approvals":[{"approvalId":"$approvalId","summary":"Run tests","toolCallId":"call-1","toolName":"run_command","canAllow":true,"scopes":["once","always"]}],"questions":[]}"""

    private fun questionPromptJson(
        chatId: String,
        runId: String = "run-$chatId",
        promptId: String = "prompt-1"
    ): String = """{"protocolVersion":1,"chatId":"$chatId","runId":"$runId","state":"needs_input","approvals":[],"questions":[{"promptId":"$promptId","toolCallId":"call-2","questions":[{"question":"Which database?","header":"Storage","multiSelect":false,"options":[{"label":"Postgres","description":"Relational database"},{"label":"SQLite","description":"A local file"}]}]}]}"""

    private fun idlePromptJson(chatId: String): String =
        """{"protocolVersion":1,"chatId":"$chatId","runId":null,"state":null,"approvals":[],"questions":[]}"""
    private fun runSseFrame(streamId: String, sequence: Int, type: String, payload: String): String =
        "id: $sequence\nevent: $type\ndata: {\"protocolVersion\":1,\"streamId\":\"$streamId\"," +
            "\"sequence\":$sequence,\"timestamp\":\"2026-09-01T12:01:00Z\",\"type\":\"$type\"," +
            "\"terminal\":false,\"payload\":$payload}\n\n"

    private fun approvalEventFeed(chatId: String, runId: String = "run-$chatId"): String =
        runSseFrame(
            streamId = runId,
            sequence = 1,
            type = "approval_required",
            payload = """{"approvalId":"approval-1","summary":"Run tests","toolCallId":"call-1","toolName":"run_command","canAllow":true,"scopes":["once","always"]}"""
        )

    private fun questionEventFeed(chatId: String, runId: String = "run-$chatId"): String =
        runSseFrame(
            streamId = runId,
            sequence = 1,
            type = "question_required",
            payload = """{"promptId":"prompt-1","toolCallId":"call-2","questions":[{"question":"Which database?","header":"Storage","multiSelect":false,"options":[{"label":"Postgres","description":"Relational database"},{"label":"SQLite","description":"A local file"}]}]}"""
        )


    private fun errorEnvelope(code: String): String =
        """{"error":{"code":"$code","message":"Test failure.","requestId":"req_1","retryable":false}}"""

    private fun usageSummaryJson(range: String): String = json.encodeToString(
        AidenUsageSummary(
            range = range,
            startDate = "2026-09-01",
            endDate = "2026-09-01",
            totals = AidenUsageTotals(
                requests = 0,
                completedRequests = 0,
                failedRequests = 0,
                cancelledRequests = 0,
                reportedTokenRequests = 0,
                unmeteredRequests = 0,
                localRequests = 0,
                costedRequests = 0,
                unpricedHostedRequests = 0,
                hostedCostUsd = 0.0,
                activeDays = 0,
                currentStreak = 0,
                longestStreak = 0,
                tokens = AidenUsageTokens(
                    input = 0,
                    output = 0,
                    cacheRead = 0,
                    cacheWrite = 0,
                    cacheWrite1h = 0,
                    reasoning = 0,
                    total = 0
                )
            ),
            days = emptyList(),
            models = emptyList()
        )
    )

    private fun runApproval(
        summary: String = "Run tests",
        toolName: String = "run_command",
        canAllow: Boolean = true,
        scopes: List<AidenApprovalScope>? = listOf(AidenApprovalScope.ONCE),
        card: AidenApprovalCard? = null
    ) = AidenRemoteRunApproval(
        approvalId = "approval-1",
        summary = summary,
        toolCallId = "call-1",
        toolName = toolName,
        canAllow = canAllow,
        scopes = scopes,
        card = card
    )

    private inner class PromptDesk(
        val instanceId: String = "prompt-host",
        val capabilities: List<AidenRemoteCapability> = PROMPT_DEFAULT_CAPABILITIES,
        val features: List<String> = listOf("chat-summaries-v1", "phone-run-control-v1"),
        val host: AidenServerHost? = AidenServerHost(
            AidenServerHost.Platform.DARWIN,
            AidenServerHost.Kind.DESKTOP
        )
    ) {
        val server = MockWebServer()
        @Volatile var page: List<AidenChatSummary> = emptyList()
        @Volatile var promptPayloads: Map<String, String> = emptyMap()
        @Volatile var promptErrorStatus: Int? = null
        @Volatile var runEventFeeds: Map<String, String> = emptyMap()
        @Volatile var approvalResponseStatus: Int = 200
        @Volatile var questionResponseStatus: Int = 200
        @Volatile var usageMonthRefuses: Boolean = false
        @Volatile var holdApproval: CountDownLatch? = null
        val promptRequests = java.util.concurrent.CopyOnWriteArrayList<String>()
        val runEventRequests = java.util.concurrent.CopyOnWriteArrayList<String>()
        val approvalBodies = java.util.concurrent.CopyOnWriteArrayList<String>()
        val questionBodies = java.util.concurrent.CopyOnWriteArrayList<String>()
        val usageRanges = java.util.concurrent.CopyOnWriteArrayList<String>()
        val summaryRequests = AtomicInteger()

        init {
            server.dispatcher = object : Dispatcher() {
                override fun dispatch(request: RecordedRequest): MockResponse {
                    val url = request.requestUrl!!
                    val path = url.encodedPath
                    val method = request.method.orEmpty()
                    val body = if (method == "POST") request.body.readUtf8() else ""
                    return when {
                        path.endsWith("/server") && method == "GET" -> MockResponse().setBody(
                            json.encodeToString(
                                AidenServer(
                                    instanceId = instanceId,
                                    name = instanceId,
                                    capabilities = capabilities,
                                    serverCapabilities = capabilities,
                                    features = features,
                                    host = host
                                )
                            )
                        )
                        path.endsWith("/device/capabilities") && method == "POST" ->
                            MockResponse().setResponseCode(400).setBody(errorEnvelope("invalid_request"))
                        path.endsWith("/workspaces") && method == "GET" -> MockResponse().setBody(
                            """{"workspaces":[{"id":"workspace-1","name":"Workspace","permission":"ask","revision":"rev-1"}]}"""
                        )
                        path.endsWith("/chat-summaries") && method == "GET" -> {
                            summaryRequests.incrementAndGet()
                            val summaries = page.joinToString(",") {
                                json.encodeToString(AidenChatSummary.serializer(), it)
                            }
                            MockResponse().setBody("""{"summaries":[$summaries]}""")
                        }
                        path.contains("/runs/current/prompt") && method == "GET" -> {
                            val chatId = Regex("/chats/([^/]+)/runs/current/prompt$")
                                .find(path)?.groupValues?.get(1).orEmpty()
                            promptRequests += chatId
                            val errorStatus = promptErrorStatus
                            if (errorStatus != null) {
                                MockResponse().setResponseCode(errorStatus)
                                    .setBody(errorEnvelope("capability_denied"))
                            } else {
                                MockResponse().setBody(promptPayloads[chatId] ?: idlePromptJson(chatId))
                            }
                        }
                        path.contains("/runs/current/events") && method == "GET" -> {
                            val chatId = Regex("/chats/([^/]+)/runs/current/events$")
                                .find(path)?.groupValues?.get(1).orEmpty()
                            runEventRequests += chatId
                            val feed = runEventFeeds[chatId]
                            if (feed != null) {
                                MockResponse().setHeader("Content-Type", "text/event-stream").setBody(feed)
                            } else {
                                MockResponse().setResponseCode(503)
                            }
                        }
                        path.contains("/approvals/") && path.endsWith("/respond") && method == "POST" -> {
                            val match = Regex("/runs/([^/]+)/approvals/([^/]+)/respond$").find(path)
                            val runId = match?.groupValues?.get(1).orEmpty()
                            val approvalId = match?.groupValues?.get(2).orEmpty()
                            approvalBodies += body
                            holdApproval?.let { check(it.await(8, TimeUnit.SECONDS)) }
                            if (approvalResponseStatus != 200) {
                                MockResponse().setResponseCode(approvalResponseStatus)
                                    .setBody(errorEnvelope("internal_error"))
                            } else {
                                val decision = Regex("\"decision\"\\s*:\\s*\"([^\"]+)\"")
                                    .find(body)?.groupValues?.get(1) ?: "deny"
                                val scope = Regex("\"scope\"\\s*:\\s*\"([^\"]+)\"")
                                    .find(body)?.groupValues?.get(1)
                                val scopePart = if (scope != null) ",\"scope\":\"$scope\"" else ""
                                MockResponse().setBody(
                                    """{"runId":"$runId","approvalId":"$approvalId","decision":"$decision"$scopePart,"resolvedAt":"2026-09-01T12:05:00Z"}"""
                                )
                            }
                        }
                        path.contains("/questions/") && path.endsWith("/respond") && method == "POST" -> {
                            val match = Regex("/runs/([^/]+)/questions/([^/]+)/respond$").find(path)
                            val runId = match?.groupValues?.get(1).orEmpty()
                            val promptId = match?.groupValues?.get(2).orEmpty()
                            questionBodies += body
                            if (questionResponseStatus != 200) {
                                MockResponse().setResponseCode(questionResponseStatus)
                                    .setBody(errorEnvelope("internal_error"))
                            } else {
                                MockResponse().setBody(
                                    """{"runId":"$runId","promptId":"$promptId","outcome":"answered","resolvedAt":"2026-09-01T12:05:00Z"}"""
                                )
                            }
                        }
                        path.endsWith("/usage") && method == "GET" -> {
                            val range = url.queryParameter("range") ?: "30d"
                            usageRanges += range
                            if (range == "month" && usageMonthRefuses) {
                                MockResponse().setResponseCode(400)
                                    .setBody(errorEnvelope("invalid_request"))
                            } else {
                                MockResponse().setBody(usageSummaryJson(range))
                            }
                        }
                        path.endsWith("/models") && method == "GET" ->
                            MockResponse().setBody("""{"providers":[]}""")
                        else -> MockResponse().setResponseCode(503)
                    }
                }
            }
            server.start()
        }

        fun pairing() = AidenPairingExchange(
            instanceId = instanceId,
            deviceId = "$instanceId-device",
            endpoint = server.url("/api/aiden/v1").toString(),
            serverSpkiSha256 = "sha256/test",
            credential = "synthetic",
            capabilities = capabilities
        )
    }

    private inner class PromptHarness(val main: TestMain, val desk: PromptDesk) {
        private val root: File = tempFolder.newFolder()
        private val store = AidenInstallationStore(root, InMemoryAidenSecureStore())
        private val cache = AidenChatCache(root = File(root, "cache"))
        private val scope = CoroutineScope(main + Job())
        private val owners = ViewModelStore()
        val coordinator: AidenRemoteCoordinator
        val home: AidenWorkspaceHomeViewModel
        private val homeJob: Job

        init {
            store.addInstallation(desk.pairing(), null)
            coordinator = AidenRemoteCoordinator(store, root, cache, scope = scope)
            home = AidenWorkspaceHomeViewModel(coordinator, cache, inboxPromptCopy = promptCopy)
            owners.put("home", home)
            homeJob = home.viewModelScope.coroutineContext.job
        }

        suspend fun waitFor(what: String, condition: () -> Boolean) {
            withTimeout(5_000) { while (!condition()) delay(10) }
            check(condition()) { what }
        }

        suspend fun connected() {
            waitFor("connected and chats loaded") {
                coordinator.activeInstanceId == desk.instanceId &&
                    coordinator.connectionState.value == AidenConnectionState.CONNECTED &&
                    coordinator.serverInfo.value != null &&
                    !home.isLoading.value &&
                    home.chats.value.map { it.id }.toSet() == desk.page.map { it.id }.toSet()
            }
        }

        suspend fun close() {
            desk.holdApproval?.countDown()
            owners.clear()
            scope.cancel()
            desk.server.shutdown()
            joinAll(homeJob, scope.coroutineContext.job)
        }
    }

    private fun promptScenario(desk: PromptDesk, body: suspend PromptHarness.() -> Unit) {
        val main = TestMain()
        Dispatchers.setMain(main)
        try {
            runBlocking(main) {
                val harness = PromptHarness(main, desk)
                try {
                    harness.body()
                } finally {
                    harness.close()
                }
            }
        } finally {
            Dispatchers.resetMain()
            main.close()
        }
    }

    private class TestMain : MainCoroutineDispatcher() {
        @Volatile private var thread: Thread? = null
        val executor = Executors.newSingleThreadExecutor { task ->
            Thread(task, "cards-test-main").also { thread = it }
        }
        override val immediate: MainCoroutineDispatcher get() = this
        override fun isDispatchNeeded(context: CoroutineContext) = Thread.currentThread() !== thread
        override fun dispatch(context: CoroutineContext, block: Runnable) = executor.execute(block)
        fun close() {
            executor.shutdownNow()
        }
    }
}
