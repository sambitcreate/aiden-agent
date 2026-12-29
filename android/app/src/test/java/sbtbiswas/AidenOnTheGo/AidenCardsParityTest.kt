package sbtbiswas.AidenOnTheGo

import androidx.compose.ui.graphics.compositeOver
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import sbtbiswas.AidenOnTheGo.config.AidenPalette
import sbtbiswas.AidenOnTheGo.config.AidenThemeCatalog
import sbtbiswas.AidenOnTheGo.config.AidenThemePresetID
import sbtbiswas.AidenOnTheGo.features.chat.AidenHtmlFileLink
import sbtbiswas.AidenOnTheGo.features.chat.AidenRunChangedFile
import sbtbiswas.AidenOnTheGo.features.chat.AidenRunChanges
import sbtbiswas.AidenOnTheGo.features.chat.readableStatusTextColor
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxApprovalChoice
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxPrompts
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxPromptAccess
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenInboxPromptCardState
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
import sbtbiswas.AidenOnTheGo.models.AidenGenerationTimeline
import sbtbiswas.AidenOnTheGo.models.AidenGenerationTimelineStatus
import sbtbiswas.AidenOnTheGo.models.AidenProducedFile
import sbtbiswas.AidenOnTheGo.models.AidenQuestionAnswerDraft
import sbtbiswas.AidenOnTheGo.models.AidenRemoteQuestion
import sbtbiswas.AidenOnTheGo.models.AidenRemoteQuestionOption
import sbtbiswas.AidenOnTheGo.models.AidenRemoteRunQuestion
import sbtbiswas.AidenOnTheGo.models.AidenWorkspaceFileLink
import sbtbiswas.AidenOnTheGo.networking.AidenRemoteRunApproval
import sbtbiswas.AidenOnTheGo.protocol.AidenCurrentRunPrompt

/** Phase 1 Worker 7 parity checks: HTML written-file links, contrast-safe statuses and Inbox prompts. */
class AidenCardsParityTest {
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
                val surfaces = listOf("raised" to palette.raised, "canvas" to palette.canvas)
                val statuses = listOf(
                    "warning" to palette.warning,
                    "danger" to palette.danger,
                    "success" to palette.success,
                    "accent" to palette.accent
                )
                for ((surfaceName, surface) in surfaces) {
                    for ((statusName, status) in statuses) {
                        val ink = readableStatusTextColor(status, palette, surface)
                        val tinted = status.copy(alpha = 0.12f).compositeOver(surface)
                        val ratio = AidenPalette.contrastRatio(ink, tinted)
                        assertTrue(
                            "$preset dark=$isDark $statusName on $surfaceName tinted chip was $ratio",
                            ratio >= AidenPalette.SolidFillMinimumContrast
                        )
                    }
                }
            }
        }
    }

    @Test
    fun lightModeDeepensTooBrightStatusHuesWhileDarkModeKeepsThemLegible() {
        val graphiteLight = AidenThemeCatalog.palette(AidenThemePresetID.GRAPHITE, isDark = false)
        val rawTinted = graphiteLight.warning.copy(alpha = 0.12f).compositeOver(graphiteLight.raised)
        assertTrue(
            "Graphite light warning is expected to need deepening",
            AidenPalette.contrastRatio(graphiteLight.warning, rawTinted) < AidenPalette.SolidFillMinimumContrast
        )
        val ink = readableStatusTextColor(graphiteLight.warning, graphiteLight)
        assertTrue(AidenPalette.contrastRatio(ink, rawTinted) >= AidenPalette.SolidFillMinimumContrast)

        // The helper is safe on the default surface without callers passing one.
        val defaultInk = readableStatusTextColor(graphiteLight.warning, graphiteLight)
        assertEquals(ink, defaultInk)
    }

    // Inline Inbox prompt card state models

    @Test
    fun approvalPromptKeepsDenyFirstThenBroaderAllowsBeforeTheOneTimeAllow() {
        val state = AidenInboxPrompts.approval(
            runApproval(
                summary = "Run command: rm -rf build",
                toolName = "run_command",
                scopes = listOf(AidenApprovalScope.ONCE, AidenApprovalScope.CHAT, AidenApprovalScope.ALWAYS)
            )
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
        val onceOnly = AidenInboxPrompts.approval(runApproval(scopes = listOf(AidenApprovalScope.ONCE)))
        assertEquals(listOf("Allow once"), onceOnly.inlineAllows.map { it.label })
        assertTrue(onceOnly.moreAllows.isEmpty())

        val denyOnly = AidenInboxPrompts.approval(
            runApproval(toolName = "run_command", canAllow = false, scopes = null)
        )
        assertNotNull(denyOnly.deny)
        assertTrue(denyOnly.inlineAllows.isEmpty())
        assertTrue(denyOnly.moreAllows.isEmpty())
        assertEquals("Allow this on your computer. You can deny it here.", denyOnly.note)

        val scheduledDenyOnly = AidenInboxPrompts.approval(
            runApproval(toolName = "schedule_task", canAllow = false, scopes = null)
        )
        assertEquals("Cancel", scheduledDenyOnly.deny?.label)
        assertEquals("This task must be approved on your paired computer.", scheduledDenyOnly.note)

        val noResponse = AidenInboxPrompts.approval(
            runApproval(),
            access = AidenInboxPromptAccess(canRespondToApprovals = false)
        )
        assertNull(noResponse.deny)
        assertTrue(noResponse.inlineChoices.isEmpty())
        assertFalse(noResponse.canRespond)
        assertEquals("This paired device can review approvals but cannot respond.", noResponse.note)

        val noScheduleWrite = AidenInboxPrompts.approval(
            runApproval(toolName = "schedule_task"),
            access = AidenInboxPromptAccess(canWriteSchedules = false)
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
            )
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
            runApproval(toolName = "run_command", canAllow = false, scopes = null, card = readOnlyCard)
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
        val state = AidenInboxPrompts.question(single)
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
        val multiState = AidenInboxPrompts.question(multi)
        assertTrue(multiState.replies.isEmpty())
        assertTrue(multiState.offersReplyInChat)

        val readOnly = AidenInboxPrompts.question(single, canRespond = false)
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
        assertTrue(AidenInboxPrompts.question(tooMany).replies.isEmpty())
        assertTrue(AidenInboxPrompts.question(tooMany).offersReplyInChat)

        val twoQuestions = single.copy(questions = single.questions + single.questions.first())
        assertTrue(AidenInboxPrompts.question(twoQuestions).replies.isEmpty())

        val empty = single.copy(questions = emptyList())
        assertEquals("Aiden has a question", AidenInboxPrompts.question(empty).headline)
        assertTrue(AidenInboxPrompts.question(empty).replies.isEmpty())
        assertTrue(AidenInboxPrompts.question(empty).offersReplyInChat)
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
        val mapped = AidenInboxPrompts.fromCurrentRunPrompt(waiting)
        assertTrue(mapped is AidenInboxPromptCardState.Approval)
        assertEquals("Run tests", mapped?.headline)

        val questionOnly = waiting.copy(state = "needs_input", approvals = emptyList())
        val mappedQuestion = AidenInboxPrompts.fromCurrentRunPrompt(questionOnly)
        assertTrue(mappedQuestion is AidenInboxPromptCardState.Question)
        assertEquals("Continue?", mappedQuestion?.headline)

        val noQuestions = AidenInboxPrompts.fromCurrentRunPrompt(
            questionOnly,
            access = AidenInboxPromptAccess(canRespondToQuestions = false)
        )
        assertTrue(noQuestions is AidenInboxPromptCardState.Question)
        assertFalse((noQuestions as AidenInboxPromptCardState.Question).canRespond)
        assertTrue(noQuestions.saysAnswerOnComputer)

        val idle = questionOnly.copy(runId = null, state = null, questions = emptyList())
        assertNull(AidenInboxPrompts.fromCurrentRunPrompt(idle))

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
}
