package sbtbiswas.AidenOnTheGo.features.chat

import java.time.Instant
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import sbtbiswas.AidenOnTheGo.models.AidenAgentLineChanges
import sbtbiswas.AidenOnTheGo.models.AidenAgentStep
import sbtbiswas.AidenOnTheGo.models.AidenAgentStepStatus
import sbtbiswas.AidenOnTheGo.models.AidenChatMessage
import sbtbiswas.AidenOnTheGo.models.AidenChatProgressAvailability
import sbtbiswas.AidenOnTheGo.models.AidenChatRole
import sbtbiswas.AidenOnTheGo.models.AidenChatTask
import sbtbiswas.AidenOnTheGo.models.AidenChatTaskProgress
import sbtbiswas.AidenOnTheGo.models.AidenChatTaskStatus
import sbtbiswas.AidenOnTheGo.models.AidenChronologicalProjection
import sbtbiswas.AidenOnTheGo.models.AidenChronologicalRow
import sbtbiswas.AidenOnTheGo.models.AidenGenerationTimeline
import sbtbiswas.AidenOnTheGo.models.AidenGenerationTimelineStatus
import sbtbiswas.AidenOnTheGo.models.AidenWorkspace
import sbtbiswas.AidenOnTheGo.models.AidenWorkspaceGitSummary
import sbtbiswas.AidenOnTheGo.models.AidenWorkspacePermission

class AidenRunSummaryTest {
    private fun step(
        id: String,
        tool: String,
        status: AidenAgentStepStatus = AidenAgentStepStatus.COMPLETED,
        target: String? = null,
        lines: Pair<Int, Int>? = null,
        order: Int = 0,
        offset: Int = 0
    ) = AidenAgentStep(
        id = id, order = order, kind = AidenAgentStep.Kind.TOOL, toolCallId = "call-${order + 1}", toolName = tool, label = tool,
        status = status, startedAt = 1_000.0, updatedAt = 1_000.0, finishedAt = 1_000.0,
        contentOffset = offset, target = target,
        lineChanges = lines?.let { AidenAgentLineChanges(it.first, it.second) }
    )

    private fun toolRow(id: String, vararg steps: AidenAgentStep) =
        AidenChronologicalRow(id, AidenChronologicalRow.Kind.TOOL, steps = steps.toList())

    private fun textRow(id: String, text: String) = AidenChronologicalRow(id, AidenChronologicalRow.Kind.TEXT, text)

    private fun timeline(steps: List<AidenAgentStep>, finishedAt: Double? = 135_000.0) = AidenGenerationTimeline(
        version = 3, generationId = "g", status = AidenGenerationTimelineStatus.COMPLETED,
        startedAt = 1_000.0, finishedAt = finishedAt, steps = steps
    )

    // Fold

    @Test
    fun aSettledRunFromTheProjectionFoldsItsWorkAboveTheAnswer() {
        val intro = "I'll start with the upload flow.\n\n"
        val middle = "The retry gave up after the first timeout.\n\n"
        val answer = "Uploads now retry a timed-out chunk."
        val first = intro.length
        val second = (intro + middle).length
        val steps = listOf(
            step("tool-1", "read_file", target = "Uploader.swift", order = 0, offset = first),
            step("tool-2", "read_file", target = "UploadQueue.swift", order = 1, offset = first),
            step("tool-3", "run_command", order = 2, offset = first),
            step("tool-4", "edit_file", target = "Uploader.swift", lines = 8 to 3, order = 3, offset = second),
            step("tool-5", "write_file", target = "notes.md", lines = 18 to 0, order = 4, offset = second),
            step("tool-6", "run_command", order = 5, offset = second)
        )
        val message = AidenChatMessage(
            id = "m1", role = AidenChatRole.ASSISTANT, text = intro + middle + answer,
            timeline = timeline(steps), createdAt = Instant.EPOCH
        )
        val rows = AidenChronologicalProjection.rows(message.text, "", message.timeline)
        assertNotNull("The fixture must be renderer-safe", rows)

        val fold = AidenRunFold.make(rows!!, AidenTurnElapsed.completedSeconds(message), "m1")
        assertNotNull(fold)
        assertEquals("2m 14s", fold!!.workedLabel)
        assertEquals("Explored 2 files, edited 2 files, ran 2 commands", fold.summary)
        assertEquals("The answer stays in view", listOf(answer), fold.rest.map { it.text.trim() })
        assertEquals(6, fold.folded.flatMap { it.steps }.size)
        assertEquals(0, fold.failureCount)
    }

    @Test
    fun withoutATimeTheLineNamesTheWorkAlone() {
        val fold = AidenRunFold.make(
            listOf(toolRow("g", step("a", "run_command"), step("b", "run_command")), textRow("t", "Ok")),
            workedSeconds = null, scope = ""
        )
        assertEquals("Ran 2 commands", fold?.summary)
        assertNull(fold?.workedLabel)
    }

    @Test
    fun oneBareStepIsNotFoldedButOneWithRemarksIs() {
        assertNull(AidenRunFold.make(listOf(toolRow("g", step("a", "read_file")), textRow("t", "Answer")), 3.0, "m"))
        val withRemark = listOf(textRow("t0", "Checking."), toolRow("g", step("a", "read_file")), textRow("t1", "Answer"))
        assertEquals(listOf("t1"), AidenRunFold.make(withRemark, 3.0, "m")?.rest?.map { it.id })
    }

    @Test
    fun aReplyWithoutToolsIsNotFolded() {
        assertNull(AidenRunFold.make(listOf(textRow("t", "Hello")), 1.0, "m"))
    }

    @Test
    fun aStepWaitingForApprovalIsNeverHidden() {
        val rows = listOf(
            toolRow("g", step("a", "read_file"), step("b", "run_command", AidenAgentStepStatus.AWAITING_APPROVAL))
        )
        assertNull(AidenRunFold.make(rows, null, "m"))
    }

    @Test
    fun theFoldEndsBeforeAnAnsweredQuestion() {
        val rows = listOf(
            toolRow("g1", step("a", "read_file"), step("b", "read_file")),
            AidenChronologicalRow("q", AidenChronologicalRow.Kind.QUESTIONNAIRE),
            toolRow("g2", step("c", "run_command"), step("d", "run_command"))
        )
        val fold = AidenRunFold.make(rows, null, "m")!!
        assertEquals(listOf("g1"), fold.folded.map { it.id })
        assertEquals("The question and what follows it stay in view", listOf("q", "g2"), fold.rest.map { it.id })
        assertEquals("Explored 2 files", fold.summary)
    }

    @Test
    fun failuresAreCounted() {
        val rows = listOf(toolRow("g", step("a", "run_command"), step("b", "run_command", AidenAgentStepStatus.FAILED)))
        val fold = AidenRunFold.make(rows, 42.0, "m")!!
        assertEquals(1, fold.failureCount)
        assertEquals("42s", fold.workedLabel)
        assertEquals("Ran 2 commands", fold.summary)
    }

    @Test
    fun foldIdsDifferPerReply() {
        val rows = listOf(toolRow("g", step("a", "run_command"), step("b", "run_command")))
        assertNotEquals(AidenRunFold.make(rows, null, "m1")?.id, AidenRunFold.make(rows, null, "m2")?.id)
    }

    // Changes

    @Test
    fun editsAddUpAndAWriteReplacesWhatCameBefore() {
        val changes = AidenRunChanges.from(timeline(listOf(
            step("1", "edit_file", target = "Sources/Router.swift", lines = 4 to 1),
            step("2", "edit_file", target = "Sources/App.swift", lines = 2 to 0),
            step("3", "edit_file", target = "Sources/Router.swift", lines = 3 to 2),
            step("4", "write_file", target = "Sources/App.swift", lines = 10 to 0)
        )))
        assertEquals("First-touch order", listOf("Sources/Router.swift", "Sources/App.swift"), changes.files.map { it.path })
        assertEquals(listOf(7, 10), changes.files.map { it.additions })
        assertEquals(listOf(3, 0), changes.files.map { it.deletions })
    }

    @Test
    fun stepsThatChangedNothingAreLeftOut() {
        val changes = AidenRunChanges.from(timeline(listOf(
            step("1", "edit_file", AidenAgentStepStatus.FAILED, target = "a.kt", lines = 1 to 0),
            step("2", "edit_file", AidenAgentStepStatus.CANCELLED, target = "b.kt", lines = 1 to 0),
            step("3", "write_file", AidenAgentStepStatus.BLOCKED, target = "c.kt", lines = 1 to 0),
            step("4", "read_file", target = "d.kt", lines = 1 to 0),
            step("5", "edit_file", target = "  ", lines = 1 to 0),
            step("6", "edit_file", target = "e.kt")
        )))
        assertTrue(changes.isEmpty)
        assertTrue(AidenRunChanges.from(null).isEmpty)
    }

    @Test
    fun theCardFollowsTheLatestReplyAlone() {
        val edited = timeline(listOf(step("1", "edit_file", target = "a.kt", lines = 1 to 1)))
        val older = AidenChatMessage(id = "a1", role = AidenChatRole.ASSISTANT, text = "Edited", timeline = edited, createdAt = Instant.EPOCH)
        val ask = AidenChatMessage(id = "u2", role = AidenChatRole.USER, text = "And now?", createdAt = Instant.EPOCH)
        val latest = AidenChatMessage(id = "a2", role = AidenChatRole.ASSISTANT, text = "Nothing to change", createdAt = Instant.EPOCH)

        assertNull("An older run's edits may be committed since", AidenRunChanges.latest(listOf(older, ask, latest)))
        val found = AidenRunChanges.latest(listOf(older))!!
        assertEquals("a1", found.messageId)
        assertEquals(listOf("a.kt"), found.changes.files.map { it.path })
        assertNull(AidenRunChanges.latest(listOf(ask)))
    }

    @Test
    fun theCardGoesOnceTheMacReportsACleanTree() {
        fun workspace(hasFolder: Boolean = true, git: AidenWorkspaceGitSummary? = null) = AidenWorkspace(
            id = "w1", name = "Site", permission = AidenWorkspacePermission.FULL,
            hasFolder = hasFolder, git = git, revision = "1"
        )
        assertTrue("Edits still on disk", AidenRunChanges.mayHoldEdits(workspace(git = AidenWorkspaceGitSummary(isRepo = true, uncommitted = 2))))
        assertTrue("A tree the Mac has not counted", AidenRunChanges.mayHoldEdits(workspace()))
        assertFalse("Committed, here or on the Mac", AidenRunChanges.mayHoldEdits(workspace(git = AidenWorkspaceGitSummary(isRepo = true, uncommitted = 0))))
        assertFalse("No folder to commit in", AidenRunChanges.mayHoldEdits(workspace(hasFolder = false, git = AidenWorkspaceGitSummary(isRepo = true, uncommitted = 2))))
        assertFalse(AidenRunChanges.mayHoldEdits(null))
    }

    // Status line

    private fun progress(vararg tasks: AidenChatTask, availability: AidenChatProgressAvailability = AidenChatProgressAvailability.READY) =
        AidenChatTaskProgress(
            version = 1, chatId = "c", availability = availability, epoch = "e", revision = 1,
            updatedAt = Instant.EPOCH, tasks = tasks.toList()
        )

    @Test
    fun aRunningChatNamesTheTaskItIsOnAndHowFarItIs() {
        val tasks = progress(
            AidenChatTask(1, "Read the redirect", AidenChatTaskStatus.COMPLETED),
            AidenChatTask(2, "Fix the redirect", AidenChatTaskStatus.IN_PROGRESS, activeForm = "Fixing the redirect"),
            AidenChatTask(3, "Dropped", AidenChatTaskStatus.DELETED),
            AidenChatTask(4, "Add a test", AidenChatTaskStatus.PENDING)
        )
        assertEquals(
            AidenRunStatusLine(title = "Fixing the redirect", completed = 1, total = 3),
            AidenRunStatusLine.from(tasks, isRunning = true)
        )
    }

    @Test
    fun anIdleChatWhoseTaskIsStillInProgressShowsNoWorkingLine() {
        val tasks = progress(AidenChatTask(1, "Fix the redirect", AidenChatTaskStatus.IN_PROGRESS))
        assertNull(AidenRunStatusLine.from(tasks, isRunning = false))
        assertEquals("Fix the redirect", AidenRunStatusLine.from(tasks, isRunning = true)?.title)
    }

    @Test
    fun noLineWithoutATaskInProgressOrAReadyList() {
        assertNull(AidenRunStatusLine.from(progress(AidenChatTask(1, "Done", AidenChatTaskStatus.COMPLETED)), isRunning = true))
        assertNull(
            AidenRunStatusLine.from(
                progress(AidenChatTask(1, "Fix", AidenChatTaskStatus.IN_PROGRESS), availability = AidenChatProgressAvailability.UNAVAILABLE),
                isRunning = true
            )
        )
        assertNull(AidenRunStatusLine.from(null, isRunning = true))
    }
}
