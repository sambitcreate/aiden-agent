package sbtbiswas.AidenOnTheGo

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import sbtbiswas.AidenOnTheGo.features.chat.AidenMessageFooterReveal
import sbtbiswas.AidenOnTheGo.features.chat.AidenMessageOutcomePresentation
import sbtbiswas.AidenOnTheGo.features.chat.AidenToolStepGroupSummary
import sbtbiswas.AidenOnTheGo.features.chat.aidenAgentSliderMinContentHeight
import sbtbiswas.AidenOnTheGo.features.chat.aidenGroupChronologicalRows
import sbtbiswas.AidenOnTheGo.features.chat.aidenProducedFileWorkspaceReference
import sbtbiswas.AidenOnTheGo.features.chat.aidenShouldDrillIntoThinkingLevels
import sbtbiswas.AidenOnTheGo.models.AidenAgentStep
import sbtbiswas.AidenOnTheGo.models.AidenAgentStepStatus
import sbtbiswas.AidenOnTheGo.models.AidenChronologicalRow
import sbtbiswas.AidenOnTheGo.models.AidenMessageOutcome
import sbtbiswas.AidenOnTheGo.models.AidenMessageOutcomeStatus
import sbtbiswas.AidenOnTheGo.models.AidenModel
import sbtbiswas.AidenOnTheGo.models.AidenProducedFile

class AidenChatOutcomeAndToolsTest {
    private fun toolStep(
        id: String,
        toolName: String = "read_file",
        label: String = "Read file",
        status: AidenAgentStepStatus = AidenAgentStepStatus.COMPLETED,
        target: String? = "src/App.kt",
        producedFile: AidenProducedFile? = null
    ) = AidenAgentStep(
        id = id,
        order = 1,
        kind = AidenAgentStep.Kind.TOOL,
        toolName = toolName,
        label = label,
        status = status,
        startedAt = 1_000.0,
        updatedAt = 2_000.0,
        finishedAt = if (status.isActive) null else 2_000.0,
        target = target,
        producedFile = producedFile
    )

    @Test
    fun cancelledOutcomeFormatsCalmNonFailurePresentation() {
        val presentation = AidenMessageOutcomePresentation.from(
            AidenMessageOutcome(status = AidenMessageOutcomeStatus.CANCELLED, category = "interrupted")
        )
        assertEquals("Response cancelled", presentation.title)
        assertNull(presentation.detail)
        assertEquals(R.string.chat_outcome_cancelled_title, presentation.titleRes)
        assertNull(presentation.detailRes)
        assertFalse(presentation.isFailure)
    }

    @Test
    fun failedOutcomeFormatsAllTwelveCategoriesAndFallback() {
        val expected = listOf(
            "network" to ("Aiden could not reach the model provider." to R.string.chat_outcome_detail_network),
            "timeout" to ("The model provider took too long to respond." to R.string.chat_outcome_detail_timeout),
            "service_unavailable" to ("The model provider is temporarily unavailable." to R.string.chat_outcome_detail_service_unavailable),
            "rate_limit" to ("The model provider is receiving too many requests. Try again shortly." to R.string.chat_outcome_detail_rate_limit),
            "authentication" to ("The model provider rejected its credentials. Check Provider Settings in Aiden Agent on your computer." to R.string.chat_outcome_detail_authentication),
            "quota" to ("The model provider account has no available quota." to R.string.chat_outcome_detail_quota),
            "invalid_request" to ("The model provider could not accept this request. For a Bot, change its model in Edit Bot; for a Workspace chat, use the composer." to R.string.chat_outcome_detail_invalid_request),
            "context_window" to ("This conversation is too large for the selected model." to R.string.chat_outcome_detail_context_window),
            "output_limit" to ("The model reached its response limit before it could finish." to R.string.chat_outcome_detail_output_limit),
            "interrupted" to ("The response was interrupted before it could finish." to R.string.chat_outcome_detail_interrupted),
            "context_management" to ("Aiden could not prepare this conversation for the selected model." to R.string.chat_outcome_detail_context_management),
            "unknown" to ("The model provider could not complete this response." to R.string.chat_outcome_detail_fallback),
            null to ("The model provider could not complete this response." to R.string.chat_outcome_detail_fallback),
            "future_category" to ("The model provider could not complete this response." to R.string.chat_outcome_detail_fallback)
        )

        for ((category, pair) in expected) {
            val (expectedDetail, expectedDetailRes) = pair
            val presentation = AidenMessageOutcomePresentation.from(
                AidenMessageOutcome(status = AidenMessageOutcomeStatus.FAILED, category = category)
            )
            assertEquals("Category $category title", "Generation failed", presentation.title)
            assertEquals("Category $category titleRes", R.string.chat_outcome_failed_title, presentation.titleRes)
            assertEquals("Category $category detail", expectedDetail, presentation.detail)
            assertEquals("Category $category detailRes", expectedDetailRes, presentation.detailRes)
            assertTrue("Category $category should be failure", presentation.isFailure)
        }
    }

    @Test
    fun toolStepGroupSummaryCollapsesMultiStepRunsAndTracksFailuresAndRunningPreview() {
        val single = AidenToolStepGroupSummary.from(
            steps = listOf(toolStep("tool-1")),
            active = false
        )
        assertFalse(single.shouldCollapse)
        assertEquals(1, single.stepCount)
        assertEquals(0, single.failureCount)
        assertNull(single.runningLine)

        val multiRunning = AidenToolStepGroupSummary.from(
            steps = listOf(
                toolStep("tool-1", toolName = "read_file", status = AidenAgentStepStatus.COMPLETED, target = "README.md"),
                toolStep("tool-2", toolName = "run_command", label = "Run", status = AidenAgentStepStatus.FAILED, target = "npm test"),
                toolStep("tool-3", toolName = "edit_file", label = "Edit", status = AidenAgentStepStatus.RUNNING, target = "src/Main.kt")
            ),
            active = true
        )
        assertTrue(multiRunning.shouldCollapse)
        assertEquals(3, multiRunning.stepCount)
        assertEquals(1, multiRunning.failureCount)
        assertTrue(multiRunning.hasFailure)
        assertTrue(multiRunning.isRunning)
        assertNotNull(multiRunning.runningLine)
        assertTrue(multiRunning.runningLine!!.contains("src/Main.kt"))

        val awaitingApproval = AidenToolStepGroupSummary.from(
            steps = listOf(
                toolStep("tool-1"),
                toolStep("tool-2", status = AidenAgentStepStatus.AWAITING_APPROVAL)
            ),
            active = true
        )
        assertFalse(awaitingApproval.shouldCollapse)
    }

    @Test
    fun chronologicalRowGroupingMergesAdjacentToolRowsExceptAwaitingApproval() {
        val rows = listOf(
            AidenChronologicalRow("r1", AidenChronologicalRow.Kind.TOOL, steps = listOf(toolStep("tool-1"))),
            AidenChronologicalRow("r2", AidenChronologicalRow.Kind.TOOL, steps = listOf(toolStep("tool-2"))),
            AidenChronologicalRow("r3", AidenChronologicalRow.Kind.TEXT, text = "Done"),
            AidenChronologicalRow("r4", AidenChronologicalRow.Kind.TOOL, steps = listOf(toolStep("tool-3", status = AidenAgentStepStatus.AWAITING_APPROVAL))),
            AidenChronologicalRow("r5", AidenChronologicalRow.Kind.TOOL, steps = listOf(toolStep("tool-4")))
        )
        val grouped = aidenGroupChronologicalRows(rows)
        assertEquals(4, grouped.size)
        assertEquals(listOf("tool-1", "tool-2"), grouped[0].steps.map { it.id })
        assertEquals(AidenChronologicalRow.Kind.TEXT, grouped[1].kind)
        assertEquals(listOf("tool-3"), grouped[2].steps.map { it.id })
        assertEquals(listOf("tool-4"), grouped[3].steps.map { it.id })
    }

    @Test
    fun producedFileWorkspaceReferenceSupportsAnySafeExtensionAndRejectsUnsafePaths() {
        assertEquals(
            "./src/App.kt",
            aidenProducedFileWorkspaceReference(AidenProducedFile("src/App.kt", "edited", 128))
        )
        assertEquals(
            "./docs/release%20notes.md",
            aidenProducedFileWorkspaceReference(AidenProducedFile("docs/release notes.md", "written", 64))
        )
        assertEquals(
            "./report.html",
            aidenProducedFileWorkspaceReference(AidenProducedFile("report.html", "written", 64))
        )
        assertNull(aidenProducedFileWorkspaceReference(AidenProducedFile("../secret.txt", "written", 10)))
        assertNull(aidenProducedFileWorkspaceReference(AidenProducedFile("/etc/passwd", "written", 10)))
        assertNull(aidenProducedFileWorkspaceReference(AidenProducedFile("dir/file?x=1", "written", 10)))
    }

    @Test
    fun messageFooterRevealShowsAtMostOneAndPinsActiveReadAloud() {
        var now = 1_000L
        val reveal = AidenMessageFooterReveal(clock = { now })

        assertFalse(reveal.shows("m1"))
        assertTrue(reveal.shows("m1", readingAloud = true))

        reveal.tapMessage("m1")
        assertTrue(reveal.shows("m1"))
        assertFalse(reveal.shows("m2"))

        // Same tap arriving on transcript does not hide the footer.
        now += 50L
        reveal.tapTranscript()
        assertTrue(reveal.shows("m1"))

        // Tapping another message switches the revealed footer to that message only.
        now += 500L
        reveal.tapMessage("m2")
        assertFalse(reveal.shows("m1"))
        assertTrue(reveal.shows("m2"))
        // A different message being read aloud stays pinned open.
        assertTrue(reveal.shows("m1", readingAloud = true))

        // Touching the footer protects it from the same transcript tap.
        now += 500L
        reveal.touchFooter()
        now += 20L
        reveal.tapTranscript()
        assertTrue(reveal.shows("m2"))

        // A clean tap on empty transcript hides the revealed footer.
        now += 500L
        reveal.tapTranscript()
        assertFalse(reveal.shows("m2"))

        // Second tap on same message toggles it off.
        now += 500L
        reveal.tapMessage("m2")
        assertTrue(reveal.shows("m2"))
        now += 500L
        reveal.tapMessage("m2")
        assertFalse(reveal.shows("m2"))
    }

    @Test
    fun modelSheetDrillsIntoThinkingLevelsOnlyWhenMultipleLevelsExist() {
        assertFalse(aidenShouldDrillIntoThinkingLevels(AidenModel(id = "a", label = "A", thinkingLevels = null)))
        assertFalse(aidenShouldDrillIntoThinkingLevels(AidenModel(id = "b", label = "B", thinkingLevels = emptyList())))
        assertFalse(aidenShouldDrillIntoThinkingLevels(AidenModel(id = "c", label = "C", thinkingLevels = listOf("high"))))
        assertTrue(aidenShouldDrillIntoThinkingLevels(AidenModel(id = "d", label = "D", thinkingLevels = listOf("low", "high"))))
    }

    @Test
    fun agentSliderMinContentHeightIsGrowOnlyUntilWidthOrFontScaleChanges() {
        val (h1, layout1) = aidenAgentSliderMinContentHeight(0, 1080, 900, 1.0f, null)
        assertEquals(900, h1)

        // Shorter subtitle on another stop keeps the taller floor (no bounce).
        val (h2, layout2) = aidenAgentSliderMinContentHeight(h1, 1080, 820, 1.0f, layout1)
        assertEquals(900, h2)

        // Taller subtitle grows the floor.
        val (h3, layout3) = aidenAgentSliderMinContentHeight(h2, 1080, 980, 1.0f, layout2)
        assertEquals(980, h3)

        // Rotation / width change resets so the sheet can shrink.
        val (h4, layout4) = aidenAgentSliderMinContentHeight(h3, 2100, 720, 1.0f, layout3)
        assertEquals(720, h4)

        // Font scale change resets too.
        val (h5, _) = aidenAgentSliderMinContentHeight(h4, 2100, 680, 1.3f, layout4)
        assertEquals(680, h5)
    }
}
