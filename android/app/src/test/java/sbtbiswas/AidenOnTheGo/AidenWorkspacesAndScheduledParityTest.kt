package sbtbiswas.AidenOnTheGo

import java.time.Instant
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import sbtbiswas.AidenOnTheGo.features.scheduled.AidenScheduledRowTrailing
import sbtbiswas.AidenOnTheGo.features.scheduled.AidenScheduledTaskSuggestion
import sbtbiswas.AidenOnTheGo.features.scheduled.aidenScheduledRowTrailing
import sbtbiswas.AidenOnTheGo.features.scheduled.aidenScheduledRunAcceptedBanner
import sbtbiswas.AidenOnTheGo.features.shell.AidenWorkspaceRowDestructiveAction
import sbtbiswas.AidenOnTheGo.features.shell.aidenWorkspaceRowDestructiveAction
import sbtbiswas.AidenOnTheGo.features.shell.aidenWorkspacesUsesAddMenu
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenFileTreeListItem
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenGitDiffGenerationGuard
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenGitReviewFile
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenUsageHostPhase
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenUsageHostReading
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenUsageWindow
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenWorkspaceAccessState
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenWorkspaceChatRowMark
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenWorkspaceDetailTool
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenWorkspaceHtmlPreview
import sbtbiswas.AidenOnTheGo.features.workspaces.aidenFileTreeItemsWithLoadMore
import sbtbiswas.AidenOnTheGo.features.workspaces.aidenUsageRetainedSummary
import sbtbiswas.AidenOnTheGo.features.workspaces.aidenUsageShouldShowCostUsd
import sbtbiswas.AidenOnTheGo.features.workspaces.aidenWorkspaceChatRowMark
import sbtbiswas.AidenOnTheGo.features.workspaces.aidenWorkspaceChatRowStates
import sbtbiswas.AidenOnTheGo.models.AidenChatRowState
import sbtbiswas.AidenOnTheGo.models.AidenChatSummary
import sbtbiswas.AidenOnTheGo.models.AidenChatSummaryActivity
import sbtbiswas.AidenOnTheGo.models.AidenGitFile
import sbtbiswas.AidenOnTheGo.models.AidenGitFileStatus
import sbtbiswas.AidenOnTheGo.models.AidenScheduledTask
import sbtbiswas.AidenOnTheGo.models.AidenScheduledTaskMode
import sbtbiswas.AidenOnTheGo.models.AidenScheduledTaskPermission
import sbtbiswas.AidenOnTheGo.models.AidenScheduledTaskResult
import sbtbiswas.AidenOnTheGo.models.AidenUsageSummary
import sbtbiswas.AidenOnTheGo.models.AidenUsageTokens
import sbtbiswas.AidenOnTheGo.models.AidenUsageTotals
import sbtbiswas.AidenOnTheGo.models.AidenWorkspace
import sbtbiswas.AidenOnTheGo.models.AidenWorkspaceFileDocument
import sbtbiswas.AidenOnTheGo.models.AidenWorkspaceFileEntry
import sbtbiswas.AidenOnTheGo.models.AidenWorkspaceFileKind
import sbtbiswas.AidenOnTheGo.models.AidenWorkspacePermission

class AidenWorkspacesAndScheduledParityTest {

    // --- 1. Workspace Detail & Workspaces Tab Parity ---

    @Test
    fun workspaceAccessStateHandlesRequestConfirmRollbackAndAdopt() {
        val initial = AidenWorkspaceAccessState(saved = AidenWorkspacePermission.ASK)
        assertEquals(AidenWorkspacePermission.ASK, initial.displayed)
        assertEquals(initial, initial.request(AidenWorkspacePermission.ASK))

        val pending = initial.request(AidenWorkspacePermission.FULL)
        assertEquals(AidenWorkspacePermission.FULL, pending.pending)
        assertEquals(AidenWorkspacePermission.ASK, pending.displayed)
        assertNull(pending.cancel().pending)

        val saving = pending.beginConfirm(AidenWorkspacePermission.FULL)
        assertNotNull(saving)
        assertTrue(saving!!.isSaving)
        assertEquals(AidenWorkspacePermission.FULL, saving.displayed)
        // A second choice while saving is ignored.
        assertEquals(saving, saving.request(AidenWorkspacePermission.NONE))
        // Adopting an external change while saving keeps the in-flight state.
        assertEquals(saving, saving.adopt(AidenWorkspacePermission.NONE))

        // Refusal rolls back to saved.
        val rolledBack = saving.finishConfirm(accepted = false)
        assertFalse(rolledBack.isSaving)
        assertEquals(AidenWorkspacePermission.ASK, rolledBack.saved)
        assertEquals(AidenWorkspacePermission.ASK, rolledBack.displayed)

        // Acceptance promotes the target to saved.
        val accepted = pending.beginConfirm(AidenWorkspacePermission.FULL)!!.finishConfirm(accepted = true)
        assertFalse(accepted.isSaving)
        assertEquals(AidenWorkspacePermission.FULL, accepted.saved)

        // External adoption closes matching pending confirmation.
        val pendingNone = accepted.request(AidenWorkspacePermission.NONE)
        val adoptedNone = pendingNone.adopt(AidenWorkspacePermission.NONE)
        assertEquals(AidenWorkspacePermission.NONE, adoptedNone.saved)
        assertNull(adoptedNone.pending)
    }

    @Test
    fun workspaceDetailToolsAndChatRowMarksMatchIos() {
        assertTrue(AidenWorkspaceDetailTool.FILES.isAvailable(hasFolder = true))
        assertTrue(AidenWorkspaceDetailTool.GIT.isAvailable(hasFolder = true))
        assertTrue(AidenWorkspaceDetailTool.ARTIFACTS.isAvailable(hasFolder = true))

        assertFalse(AidenWorkspaceDetailTool.FILES.isAvailable(hasFolder = false))
        assertFalse(AidenWorkspaceDetailTool.GIT.isAvailable(hasFolder = false))
        assertTrue(AidenWorkspaceDetailTool.ARTIFACTS.isAvailable(hasFolder = false))

        assertEquals(AidenWorkspaceChatRowMark.WORKING, aidenWorkspaceChatRowMark(AidenChatRowState.WORKING))
        assertEquals(AidenWorkspaceChatRowMark.NEEDS_YOU, aidenWorkspaceChatRowMark(AidenChatRowState.NEEDS_APPROVAL))
        assertEquals(AidenWorkspaceChatRowMark.NEEDS_YOU, aidenWorkspaceChatRowMark(AidenChatRowState.NEEDS_INPUT))
        assertEquals(AidenWorkspaceChatRowMark.TIME, aidenWorkspaceChatRowMark(AidenChatRowState.IDLE))
        assertEquals(AidenWorkspaceChatRowMark.TIME, aidenWorkspaceChatRowMark(null))

        val summaries = listOf(
            chatSummary(id = "c1", workspaceId = "ws-1", rowState = AidenChatRowState.WORKING),
            chatSummary(id = "c2", workspaceId = "ws-1", rowState = AidenChatRowState.NEEDS_APPROVAL),
            chatSummary(id = "c3", workspaceId = "ws-1", rowState = AidenChatRowState.IDLE),
            chatSummary(id = "c4", workspaceId = "ws-other", rowState = AidenChatRowState.NEEDS_INPUT)
        )
        assertEquals(
            mapOf("c1" to AidenChatRowState.WORKING, "c2" to AidenChatRowState.NEEDS_APPROVAL),
            aidenWorkspaceChatRowStates(summaries, "ws-1")
        )
    }

    @Test
    fun workspacesTabAddMenuAndManagedWorktreeDestructiveRules() {
        assertFalse(aidenWorkspacesUsesAddMenu(null, null, null))
        assertTrue(aidenWorkspacesUsesAddMenu({}, null, null))
        assertTrue(aidenWorkspacesUsesAddMenu(null, {}, null))
        assertTrue(aidenWorkspacesUsesAddMenu(null, null, {}))

        val managed = sampleWorkspace(isManagedWorktree = true)
        val regular = sampleWorkspace(isManagedWorktree = false)

        // Never show Remove from Aiden Agent on a managed worktree, even if remove callback exists.
        assertEquals(
            AidenWorkspaceRowDestructiveAction.NONE,
            aidenWorkspaceRowDestructiveAction(managed, hasRemoveCallback = true, hasDeleteWorktreeCallback = false)
        )
        assertEquals(
            AidenWorkspaceRowDestructiveAction.DELETE_MANAGED_WORKTREE,
            aidenWorkspaceRowDestructiveAction(managed, hasRemoveCallback = true, hasDeleteWorktreeCallback = true)
        )
        assertEquals(
            AidenWorkspaceRowDestructiveAction.REMOVE_WORKSPACE,
            aidenWorkspaceRowDestructiveAction(regular, hasRemoveCallback = true, hasDeleteWorktreeCallback = true)
        )
        assertEquals(
            AidenWorkspaceRowDestructiveAction.NONE,
            aidenWorkspaceRowDestructiveAction(regular, hasRemoveCallback = false, hasDeleteWorktreeCallback = true)
        )
    }

    // --- 2. Workspace Files HTML Preview, Truncation Safety & Inline Load More ---

    @Test
    fun workspaceFilesHtmlPreviewAndTruncationSafety() {
        val report = sampleDoc("reports/summary.html", truncated = false)
        val upper = sampleDoc("INDEX.HTM", truncated = false)
        val truncatedHtml = sampleDoc("large.html", truncated = true)
        val notes = sampleDoc("notes.md", truncated = false)
        val bare = sampleDoc(".html", truncated = false)

        assertTrue(AidenWorkspaceHtmlPreview.isHtml(report.displayPath))
        assertTrue(AidenWorkspaceHtmlPreview.canPreview(report))
        assertEquals(AidenWorkspaceHtmlPreview.Mode.PREVIEW, AidenWorkspaceHtmlPreview.initialMode(report))

        assertTrue(AidenWorkspaceHtmlPreview.isHtml(upper.displayPath))
        assertTrue(AidenWorkspaceHtmlPreview.canPreview(upper))
        assertEquals(AidenWorkspaceHtmlPreview.Mode.PREVIEW, AidenWorkspaceHtmlPreview.initialMode(upper))

        assertTrue(AidenWorkspaceHtmlPreview.isHtml(truncatedHtml.displayPath))
        assertFalse(AidenWorkspaceHtmlPreview.canPreview(truncatedHtml))
        assertEquals(AidenWorkspaceHtmlPreview.Mode.SOURCE, AidenWorkspaceHtmlPreview.initialMode(truncatedHtml))

        assertFalse(AidenWorkspaceHtmlPreview.isHtml(notes.displayPath))
        assertFalse(AidenWorkspaceHtmlPreview.canPreview(notes))
        assertEquals(AidenWorkspaceHtmlPreview.Mode.SOURCE, AidenWorkspaceHtmlPreview.initialMode(notes))

        assertFalse(AidenWorkspaceHtmlPreview.isHtml(bare.displayPath))
        assertEquals(AidenWorkspaceHtmlPreview.Mode.SOURCE, AidenWorkspaceHtmlPreview.initialMode(bare))

        assertTrue(
            AidenWorkspaceHtmlPreview.canSaveDocument(
                isDirty = true,
                isSaving = false,
                canEditDocument = true,
                truncated = false
            )
        )
        assertFalse(
            AidenWorkspaceHtmlPreview.canSaveDocument(
                isDirty = true,
                isSaving = false,
                canEditDocument = true,
                truncated = true
            )
        )
    }

    @Test
    fun fileTreePlacesDirectoryLoadMoreInlineBelowParentAndRootAtBottom() {
        val dirA = AidenWorkspaceFileEntry("d1", "src", "src", AidenWorkspaceFileKind.DIRECTORY)
        val childA = AidenWorkspaceFileEntry("f1", "src/Main.kt", "Main.kt", AidenWorkspaceFileKind.FILE)
        val dirB = AidenWorkspaceFileEntry("d2", "docs", "docs", AidenWorkspaceFileKind.DIRECTORY)
        val entries = listOf(dirA, childA, dirB)

        val items = aidenFileTreeItemsWithLoadMore(
            entries = entries,
            expanded = setOf("src"),
            cursors = mapOf("" to "root-next", "src" to "src-next", "docs" to "docs-next")
        )

        assertEquals(
            listOf("entry:src", "page:src", "entry:src/Main.kt", "entry:docs", "page:"),
            items.map { it.key }
        )
        val srcLoadMore = items[1] as AidenFileTreeListItem.LoadMore
        assertEquals("src", srcLoadMore.directoryPath)
        assertEquals(dirA, srcLoadMore.directory)
        val rootLoadMore = items.last() as AidenFileTreeListItem.LoadMore
        assertEquals("", rootLoadMore.directoryPath)
        assertNull(rootLoadMore.directory)
    }

    // --- 3. Scheduled Tasks Parity ---

    @Test
    fun scheduledTaskSuggestionsRowTrailingAndAcceptedRunBanner() {
        assertEquals("Let\u2019s start a scheduled task", AidenScheduledTaskSuggestion.DEFAULT_ASK_AIDEN_PROMPT)
        assertEquals(3, AidenScheduledTaskSuggestion.ALL.size)
        assertTrue(AidenScheduledTaskSuggestion.ALL.all { it.prefillPrompt.isNotBlank() && it.title.isNotBlank() })

        val running = sampleTask(running = true, enabled = true, lastResult = AidenScheduledTaskResult.ERROR)
        assertEquals(AidenScheduledRowTrailing.Running, aidenScheduledRowTrailing(running))

        val failedPaused = sampleTask(running = false, enabled = false, lastResult = AidenScheduledTaskResult.ERROR)
        assertEquals(
            AidenScheduledRowTrailing.Toggle(enabled = false, lastRunFailed = true),
            aidenScheduledRowTrailing(failedPaused)
        )

        val healthyActive = sampleTask(running = false, enabled = true, lastResult = AidenScheduledTaskResult.SUCCESS)
        assertEquals(
            AidenScheduledRowTrailing.Toggle(enabled = true, lastRunFailed = false),
            aidenScheduledRowTrailing(healthyActive)
        )

        val banner = aidenScheduledRunAcceptedBanner(
            runId = "run_1234567890abcdef",
            format = "Run accepted (%1\$s…). It continues on your paired computer if this phone disconnects."
        )
        assertTrue(banner.contains("run_12345678…"))
    }

    // --- 4. Git & Usage Parity ---

    @Test
    fun gitDiffGenerationGuardRejectsStaleResponsesAndReviewFileSplitsBasename() {
        val guard = AidenGitDiffGenerationGuard()
        val first = guard.next()
        assertTrue(guard.isCurrent(first))

        val second = guard.next()
        assertFalse(guard.isCurrent(first))
        assertTrue(guard.isCurrent(second))

        guard.invalidate()
        assertFalse(guard.isCurrent(second))

        val file = AidenGitFile(
            id = "f-1",
            displayPath = "android/app/src/AidenGitScreen.kt",
            status = AidenGitFileStatus.MODIFIED,
            additions = 12,
            deletions = 3
        )
        val reviewFile = AidenGitReviewFile.from(file)
        assertEquals("AidenGitScreen.kt", reviewFile.fileName)
        assertEquals("android/app/src", reviewFile.folder)
    }

    @Test
    fun usageRetainsLastSavedSummaryForOfflineAndFailedHostsAndHidesZeroCost() {
        val now = Instant.parse("2026-10-15T12:00:00Z")
        val currentMonthSummary = sampleUsageSummary(range = "month", start = "2026-10-01", end = "2026-10-15")
        val oldMonthSummary = sampleUsageSummary(range = "month", start = "2026-09-01", end = "2026-09-30")
        val thirtyDaySummary = sampleUsageSummary(range = "30d", start = "2026-09-16", end = "2026-10-15")

        val retainedOffline = aidenUsageRetainedSummary(
            summary = currentMonthSummary,
            phase = AidenUsageHostPhase.OFFLINE,
            window = AidenUsageWindow.MONTH,
            now = now
        )
        assertEquals(currentMonthSummary, retainedOffline)

        val offlineReading = AidenUsageHostReading(
            instanceId = "mac-1",
            name = "Studio Mac",
            phase = AidenUsageHostPhase.OFFLINE,
            summary = retainedOffline
        )
        assertTrue(offlineReading.isCounted)
        assertTrue(offlineReading.showsSavedFigures)
        assertEquals("Offline · Last saved figures", offlineReading.statusText)

        val retainedFailed = aidenUsageRetainedSummary(
            summary = currentMonthSummary,
            phase = AidenUsageHostPhase.FAILED,
            window = AidenUsageWindow.MONTH,
            now = now
        )
        assertEquals(currentMonthSummary, retainedFailed)

        // Prior month, mismatched range, or non-sharing host must not be retained.
        assertNull(aidenUsageRetainedSummary(oldMonthSummary, AidenUsageHostPhase.OFFLINE, AidenUsageWindow.MONTH, now))
        assertNull(aidenUsageRetainedSummary(thirtyDaySummary, AidenUsageHostPhase.OFFLINE, AidenUsageWindow.MONTH, now))
        assertNull(aidenUsageRetainedSummary(currentMonthSummary, AidenUsageHostPhase.NOT_SHARED, AidenUsageWindow.MONTH, now))

        // Zero / sub-half-cent hosted cost is hidden; half a cent and above is shown.
        assertFalse(aidenUsageShouldShowCostUsd(0.0))
        assertFalse(aidenUsageShouldShowCostUsd(0.0049))
        assertTrue(aidenUsageShouldShowCostUsd(0.005))
        assertTrue(aidenUsageShouldShowCostUsd(1.25))
    }

    // --- Fixtures ---

    private fun sampleWorkspace(isManagedWorktree: Boolean) = AidenWorkspace(
        id = "ws-1",
        name = "Aiden",
        permission = AidenWorkspacePermission.ASK,
        hasFolder = true,
        isManagedWorktree = isManagedWorktree,
        revision = "rev_1"
    )

    private fun chatSummary(id: String, workspaceId: String, rowState: AidenChatRowState) = AidenChatSummary(
        id = id,
        workspaceId = workspaceId,
        title = "Chat $id",
        titlePending = false,
        createdAt = Instant.parse("2026-10-01T10:00:00Z"),
        updatedAt = Instant.parse("2026-10-01T11:00:00Z"),
        revision = "rev_1",
        activity = if (rowState == AidenChatRowState.IDLE) AidenChatSummaryActivity.IDLE else AidenChatSummaryActivity.ACTIVE,
        rowStateWire = rowState.wire
    )

    private fun sampleDoc(path: String, truncated: Boolean) = AidenWorkspaceFileDocument(
        id = "file-1",
        displayPath = path,
        content = "<h1>Hello</h1>",
        version = "v1",
        truncated = truncated
    )

    private fun sampleTask(
        running: Boolean,
        enabled: Boolean,
        lastResult: AidenScheduledTaskResult?
    ) = AidenScheduledTask(
        id = "task-1",
        revision = "rev_1",
        name = "Daily Brief",
        enabled = enabled,
        schedule = "0 8 * * 1-5",
        timezone = "America/New_York",
        mode = AidenScheduledTaskMode.LLM,
        permission = AidenScheduledTaskPermission.READ_ONLY,
        prompt = "Summarize open work.",
        notify = true,
        running = running,
        lastResult = lastResult,
        createdAt = Instant.parse("2026-10-01T08:00:00Z"),
        updatedAt = Instant.parse("2026-10-01T08:00:00Z")
    )

    private fun sampleUsageSummary(range: String, start: String, end: String) = AidenUsageSummary(
        range = range,
        startDate = start,
        endDate = end,
        totals = AidenUsageTotals(
            requests = 10,
            completedRequests = 10,
            failedRequests = 0,
            cancelledRequests = 0,
            reportedTokenRequests = 10,
            unmeteredRequests = 0,
            localRequests = 0,
            costedRequests = 10,
            unpricedHostedRequests = 0,
            hostedCostUsd = 0.0,
            activeDays = 2,
            currentStreak = 2,
            longestStreak = 2,
            tokens = AidenUsageTokens(100, 200, 0, 0, null, 0, 300)
        ),
        days = emptyList(),
        models = emptyList()
    )
}
