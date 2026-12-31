package sbtbiswas.AidenOnTheGo

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.async
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.yield
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import sbtbiswas.AidenOnTheGo.features.chat.AidenChatRenameController
import sbtbiswas.AidenOnTheGo.features.chat.AidenChatRenameOutcome
import sbtbiswas.AidenOnTheGo.features.chat.AidenChatRenameTransport
import sbtbiswas.AidenOnTheGo.features.chat.AidenChatRenameValidator
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenGitCommitScope
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenGitCommitSelection
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenGitComparisonController
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenGitComparisonData
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenGitComparisonFile
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenGitComparisonState
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenGitComparisonTransport
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenGitDiffLine
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenGitReviewFile
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenGitReviewRules
import sbtbiswas.AidenOnTheGo.features.workspaces.AidenGitReviewTone
import sbtbiswas.AidenOnTheGo.features.workspaces.aidenGitDiffDisplayLine
import sbtbiswas.AidenOnTheGo.models.AidenChat
import sbtbiswas.AidenOnTheGo.models.AidenGitComparison
import sbtbiswas.AidenOnTheGo.models.AidenGitDiff
import sbtbiswas.AidenOnTheGo.models.AidenGitFile
import sbtbiswas.AidenOnTheGo.models.AidenGitFileStatus
import java.time.Instant

class AidenChatRenameAndGitComparisonTest {
    // MARK: Commit scope (ported from iOS AidenWorkspacesListGitTests)

    private fun file(
        id: String,
        staged: Boolean? = null,
        additions: Int? = 1,
        deletions: Int? = 0,
        status: AidenGitFileStatus = AidenGitFileStatus.MODIFIED
    ): AidenGitFile = AidenGitFile(
        id = id,
        displayPath = "$id.swift",
        status = status,
        staged = staged,
        additions = additions,
        deletions = deletions
    )

    @Test
    fun stagedScopeTakesOnlyStagedFilesAndSaysWhatItLeavesOut() {
        val files = listOf(file("a", staged = true), file("b", staged = false), file("c", staged = null))
        assertEquals(setOf("a"), AidenGitCommitScope.STAGED_ONLY.includedIds(files))
        assertEquals(setOf("a", "b", "c"), AidenGitCommitScope.ALL_CHANGES.includedIds(files))
        val notice = AidenGitCommitScope.STAGED_ONLY.noticeSpec(files)
        assertNotNull(notice)
        assertEquals(2, notice?.count)
        assertEquals(R.plurals.git_scope_leave_out_staged, notice?.pluralRes)
        assertNull(AidenGitCommitScope.ALL_CHANGES.noticeSpec(files))
        assertTrue(AidenGitCommitScope.STAGED_ONLY.stagedOnly)
        assertFalse(AidenGitCommitScope.ALL_CHANGES.stagedOnly)
        assertFalse(AidenGitCommitScope.SELECTED_FILES.stagedOnly)
        assertEquals(R.string.git_scope_staged, AidenGitCommitScope.STAGED_ONLY.titleRes)
        assertEquals(
            1,
            AidenGitCommitScope.STAGED_ONLY.noticeSpec(listOf(file("a", staged = true), file("b", staged = false)))?.count
        )
    }

    @Test
    fun stagedScopeFallsBackToEveryChangeWhenNothingIsStaged() {
        val files = listOf(file("a", staged = false), file("b", staged = null))
        assertEquals(AidenGitCommitScope.ALL_CHANGES, AidenGitCommitScope.resolved(AidenGitCommitScope.STAGED_ONLY, files))
        assertEquals(setOf("a", "b"), AidenGitCommitScope.STAGED_ONLY.includedIds(files))
        assertNull(AidenGitCommitScope.STAGED_ONLY.noticeSpec(files))
        assertEquals(
            AidenGitCommitScope.STAGED_ONLY,
            AidenGitCommitScope.resolved(AidenGitCommitScope.STAGED_ONLY, listOf(file("a", staged = true)))
        )
    }

    @Test
    fun selectedScopeTracksFilesAndNeverFallsBackToEveryChange() {
        val files = listOf(file("a", staged = false), file("b", staged = true))
        assertEquals(setOf("b"), AidenGitCommitScope.SELECTED_FILES.includedIds(files, setOf("b")))
        val selectedNotice = AidenGitCommitScope.SELECTED_FILES.noticeSpec(files, setOf("b"))
        assertEquals(1, selectedNotice?.count)
        assertEquals(R.plurals.git_scope_leave_out_selected, selectedNotice?.pluralRes)
        assertTrue(AidenGitCommitScope.hasSelectedFiles(files, setOf("b")))
        assertFalse(AidenGitCommitScope.hasSelectedFiles(files, setOf("missing")))

        val resolved = AidenGitCommitSelection().toggleFile("b", files)
        assertEquals(AidenGitCommitScope.SELECTED_FILES, resolved.scope)
        assertEquals(setOf("a"), resolved.includedIds(files))

        val empty = resolved.toggleFile("a", files)
        assertEquals(AidenGitCommitScope.SELECTED_FILES, empty.scope)
        assertTrue(empty.includedIds(files).isEmpty())
        assertFalse(empty.canCommit("Message", files))
    }

    @Test
    fun commitSelectionDropsStaleIdsAndResolvesScopes() {
        val files = listOf(file("a", staged = true), file("b", staged = false))
        val selection = AidenGitCommitSelection(
            scope = AidenGitCommitScope.STAGED_ONLY,
            selectedIds = setOf("stale", "b")
        ).resolved(files)
        assertEquals(AidenGitCommitScope.STAGED_ONLY, selection.scope)
        assertEquals(setOf("b"), selection.selectedIds)
        assertEquals(setOf("a"), selection.includedIds(files))
        val notice = selection.noticeSpec(files)
        assertEquals(1, notice?.count)
        assertEquals(R.plurals.git_scope_leave_out_staged, notice?.pluralRes)

        val fallback = AidenGitCommitSelection(AidenGitCommitScope.STAGED_ONLY).resolved(listOf(file("b", staged = false)))
        assertEquals(AidenGitCommitScope.ALL_CHANGES, fallback.scope)
    }

    @Test
    fun reviewRulesMatchIosCommitValidationAndTotals() {
        val source = AidenGitFile(
            id = "file_a",
            displayPath = "a.swift",
            status = AidenGitFileStatus.MODIFIED,
            staged = true,
            additions = 7,
            deletions = 2
        )
        val reviewFile = AidenGitReviewFile.from(source)
        assertEquals("file_a", reviewFile.id)
        assertEquals("a.swift", reviewFile.path)
        assertEquals(AidenGitReviewFile.Change.MODIFIED, reviewFile.change)
        assertEquals("a.swift", reviewFile.fileName)
        assertNull(reviewFile.folder)

        assertTrue(AidenGitReviewRules.canCommit("Fix", setOf("file_a"), listOf(reviewFile)))
        assertFalse(AidenGitReviewRules.canCommit("Fix", setOf("a.swift"), listOf(reviewFile)))
        assertFalse(AidenGitReviewRules.canCommit("   ", setOf("file_a"), listOf(reviewFile)))
        assertFalse(AidenGitReviewRules.canCommit("Fix", emptySet(), listOf(reviewFile)))

        val binary = AidenGitReviewFile.from(file("logo", additions = null, deletions = null))
        assertNull(AidenGitReviewRules.totals(listOf(binary)))
        assertNull(AidenGitReviewRules.totals(emptyList()))
        val counted = AidenGitReviewFile.from(file("a", additions = 7, deletions = 2))
        val addedOnly = AidenGitReviewFile.from(file("b", additions = 5, deletions = null))
        val totals = AidenGitReviewRules.totals(listOf(binary, counted, addedOnly))
        assertEquals(12, totals?.additions)
        assertEquals(2, totals?.deletions)
    }

    @Test
    fun reviewFileChangesCarryLocalizedLabelsAndIosTones() {
        fun change(status: AidenGitFileStatus): AidenGitReviewFile.Change =
            AidenGitReviewFile.from(file("f", status = status)).change

        assertEquals(R.string.git_change_added, change(AidenGitFileStatus.ADDED).titleRes)
        assertEquals(AidenGitReviewTone.SUCCESS, change(AidenGitFileStatus.ADDED).tone)
        assertEquals(R.string.git_change_modified, change(AidenGitFileStatus.MODIFIED).titleRes)
        assertEquals(AidenGitReviewTone.NEUTRAL, change(AidenGitFileStatus.MODIFIED).tone)
        assertEquals(R.string.git_change_deleted, change(AidenGitFileStatus.DELETED).titleRes)
        assertEquals(AidenGitReviewTone.DANGER, change(AidenGitFileStatus.DELETED).tone)
        assertEquals(R.string.git_change_renamed, change(AidenGitFileStatus.RENAMED).titleRes)
        assertEquals(AidenGitReviewTone.NEUTRAL, change(AidenGitFileStatus.RENAMED).tone)
        assertEquals(R.string.git_change_new, change(AidenGitFileStatus.UNTRACKED).titleRes)
        assertEquals(AidenGitReviewTone.SUCCESS, change(AidenGitFileStatus.UNTRACKED).tone)
        assertEquals(R.string.git_change_conflict, change(AidenGitFileStatus.CONFLICTED).titleRes)
        assertEquals(AidenGitReviewTone.WARNING, change(AidenGitFileStatus.CONFLICTED).tone)
    }

    // MARK: Diff parsing (ported from iOS AidenGitDiffLine)

    @Test
    fun diffHeadersAreNotMistakenForChangedLines() {
        val diff = listOf(
            "diff --git a/notes.md b/notes.md",
            "index 3b18e51..a9c4f1e 100644",
            "--- a/notes.md",
            "+++ b/notes.md",
            "@@ -1,3 +1,3 @@",
            " # Notes",
            "--- old rule",
            "+++ new rule",
            "\\ No newline at end of file"
        ).joinToString("\n")
        val lines = AidenGitDiffLine.parse(diff)
        assertEquals(
            listOf(
                AidenGitDiffLine.Kind.HEADER,
                AidenGitDiffLine.Kind.HEADER,
                AidenGitDiffLine.Kind.HEADER,
                AidenGitDiffLine.Kind.HEADER,
                AidenGitDiffLine.Kind.HUNK,
                AidenGitDiffLine.Kind.CONTEXT,
                AidenGitDiffLine.Kind.REMOVED,
                AidenGitDiffLine.Kind.ADDED,
                AidenGitDiffLine.Kind.CONTEXT
            ),
            lines.map { it.kind }
        )
        assertEquals("# Notes", lines[5].body)
        assertEquals("-- old rule", lines[6].body)
        assertEquals("++ new rule", lines[7].body)
        assertEquals("\\ No newline at end of file", lines[8].body)
        assertEquals("--- a/notes.md", lines[2].body)
    }

    @Test
    fun secondFileWithoutGitSeparatorStartsWithHeaders() {
        val diff = listOf(
            "--- a/one.txt",
            "+++ b/one.txt",
            "@@ -1,2 +1,2 @@",
            " kept",
            "-old",
            "+new",
            "--- a/two.txt",
            "+++ b/two.txt",
            "@@ -1 +1,2 @@",
            " first",
            "+second"
        ).joinToString("\n")
        val lines = AidenGitDiffLine.parse(diff)
        assertEquals(
            listOf(
                AidenGitDiffLine.Kind.HEADER,
                AidenGitDiffLine.Kind.HEADER,
                AidenGitDiffLine.Kind.HUNK,
                AidenGitDiffLine.Kind.CONTEXT,
                AidenGitDiffLine.Kind.REMOVED,
                AidenGitDiffLine.Kind.ADDED,
                AidenGitDiffLine.Kind.HEADER,
                AidenGitDiffLine.Kind.HEADER,
                AidenGitDiffLine.Kind.HUNK,
                AidenGitDiffLine.Kind.CONTEXT,
                AidenGitDiffLine.Kind.ADDED
            ),
            lines.map { it.kind }
        )
    }

    @Test
    fun diffWithoutHeadersStillSortsItsLinesAndHonorsMarkerSetting() {
        val lines = AidenGitDiffLine.parse("+added\n-removed\n kept")
        assertEquals(
            listOf(AidenGitDiffLine.Kind.ADDED, AidenGitDiffLine.Kind.REMOVED, AidenGitDiffLine.Kind.CONTEXT),
            lines.map { it.kind }
        )
        assertEquals(listOf("added", "removed", "kept"), lines.map { it.body })
        assertTrue(AidenGitDiffLine.parse("").isEmpty())
        assertEquals("+added", aidenGitDiffDisplayLine(lines[0], markersSymbols = true))
        assertEquals("added", aidenGitDiffDisplayLine(lines[0], markersSymbols = false))
        assertEquals(" kept", aidenGitDiffDisplayLine(lines[2], markersSymbols = true))
        assertEquals("kept", aidenGitDiffDisplayLine(lines[2], markersSymbols = false))
        val header = AidenGitDiffLine(AidenGitDiffLine.Kind.HEADER, "diff --git a/x b/x")
        assertEquals("diff --git a/x b/x", aidenGitDiffDisplayLine(header, markersSymbols = false))
    }

    // MARK: Comparison state transitions

    private class FakeComparisonTransport(
        var load: suspend (String, String, String) -> AidenGitComparisonData,
        var loadFile: (suspend (String, String, String) -> AidenGitDiff?)? = null
    ) : AidenGitComparisonTransport {
        val loadCalls = mutableListOf<Triple<String, String, String>>()
        val fileLoadCalls = mutableListOf<Triple<String, String, String>>()

        override suspend fun loadComparisonDiff(
            workspaceId: String,
            baseRef: String,
            headRef: String
        ): AidenGitComparisonData {
            loadCalls += Triple(workspaceId, baseRef, headRef)
            return load(workspaceId, baseRef, headRef)
        }

        override suspend fun loadComparisonFileDiff(
            workspaceId: String,
            comparisonId: String,
            fileId: String
        ): AidenGitDiff? {
            fileLoadCalls += Triple(workspaceId, comparisonId, fileId)
            return loadFile?.invoke(workspaceId, comparisonId, fileId)
        }
    }

    private val comparisonFallbackError = "Aiden couldn't compare these branches."

    private fun comparisonData(withDiffForA: Boolean = true): AidenGitComparisonData {
        val comparison = AidenGitComparison(
            comparisonId = "cmp-1",
            base = "main",
            head = "feature",
            files = listOf(
                file("a", additions = 4, deletions = 1),
                file("b", additions = null, deletions = null, status = AidenGitFileStatus.UNTRACKED)
            )
        )
        val diffs = if (withDiffForA) {
            mapOf("a" to AidenGitDiff(displayPath = "a.swift", diff = "+new\n-old\n kept", truncated = false))
        } else {
            emptyMap()
        }
        return AidenGitComparisonData.from(comparison, diffs)
    }

    @Test
    fun comparisonLoadsWithExactArgumentsAndExposesTotals() = runBlocking {
        val data = comparisonData()
        val transport = FakeComparisonTransport(load = { _, _, _ -> data })
        val controller = AidenGitComparisonController(transport, "ws-1", "main", "feature", comparisonFallbackError)

        controller.load()

        assertFalse(controller.currentState.isLoading)
        assertEquals(data, controller.currentState.data)
        assertNull(controller.currentState.errorMessage)
        assertEquals(listOf(Triple("ws-1", "main", "feature")), transport.loadCalls)
        assertEquals(4, controller.currentState.data?.totals?.additions)
        assertEquals(1, controller.currentState.data?.totals?.deletions)
        assertEquals("a.swift", controller.currentState.data?.files?.first()?.diff?.displayPath)
        assertNull(controller.currentState.data?.files?.last()?.diff)
    }

    @Test
    fun comparisonTogglesLoadedFilesAndLoadsLazyDiffs() = runBlocking {
        val data = comparisonData(withDiffForA = false)
        val lazyDiff = AidenGitDiff(displayPath = "a.swift", diff = "+lazy", truncated = true)
        val transport = FakeComparisonTransport(
            load = { _, _, _ -> data },
            loadFile = { _, _, fileId -> if (fileId == "a") lazyDiff else null }
        )
        val controller = AidenGitComparisonController(transport, "ws-1", "main", "feature", comparisonFallbackError)
        controller.load()
        controller.toggleFile("a")

        assertEquals(setOf("a"), controller.currentState.expandedFileIds)
        assertTrue(controller.currentState.loadingDiffIds.isEmpty())
        assertTrue(controller.currentState.missingDiffIds.isEmpty())
        assertEquals(lazyDiff, controller.currentState.data?.files?.first { it.file.id == "a" }?.diff)
        assertEquals(listOf(Triple("ws-1", "cmp-1", "a")), transport.fileLoadCalls)

        controller.toggleFile("a")
        assertTrue(controller.currentState.expandedFileIds.isEmpty())

        controller.toggleFile("b")
        assertEquals(setOf("b"), controller.currentState.expandedFileIds)
        assertEquals(setOf("b"), controller.currentState.missingDiffIds)
        assertTrue(controller.currentState.loadingDiffIds.isEmpty())
    }

    @Test
    fun comparisonRetriesMissingAndFailedFileDiffs() = runBlocking {
        val data = comparisonData(withDiffForA = false)
        var failure: Exception? = IllegalStateException("No diff")
        var response: AidenGitDiff? = null
        val transport = FakeComparisonTransport(
            load = { _, _, _ -> data },
            loadFile = { _, _, _ -> failure?.let { throw it } ?: response }
        )
        val controller = AidenGitComparisonController(transport, "ws-1", "main", "feature", comparisonFallbackError)
        controller.load()

        controller.toggleFile("a")
        assertEquals("No diff", controller.currentState.fileDiffErrors["a"])
        assertTrue("a" in controller.currentState.expandedFileIds)

        failure = null
        response = AidenGitDiff(displayPath = "a.swift", diff = "+fixed", truncated = false)
        controller.retryFileDiff("a")
        assertNull(controller.currentState.fileDiffErrors["a"])
        assertEquals(response, controller.currentState.data?.files?.first { it.file.id == "a" }?.diff)
        assertEquals(2, transport.fileLoadCalls.size)
    }

    @Test
    fun comparisonFailureRetainsErrorUntilRetrySucceeds() = runBlocking {
        var fail = true
        val data = comparisonData()
        val transport = FakeComparisonTransport(load = { _, _, _ ->
            if (fail) throw IllegalStateException("Offline") else data
        })
        val controller = AidenGitComparisonController(transport, "ws-1", "main", "feature", comparisonFallbackError)

        controller.load()
        assertFalse(controller.currentState.isLoading)
        assertNull(controller.currentState.data)
        assertEquals("Offline", controller.currentState.errorMessage)

        fail = false
        controller.retry()
        assertNull(controller.currentState.errorMessage)
        assertEquals(data, controller.currentState.data)
        assertEquals(2, transport.loadCalls.size)
    }

    @Test
    fun comparisonStateFlowEmitsLoadingDuringFileDiffLoadAndRetry() = runBlocking {
        val data = comparisonData(withDiffForA = false)
        val firstLoadStarted = CompletableDeferred<Unit>()
        val firstLoadRelease = CompletableDeferred<Unit>()
        val retryLoadStarted = CompletableDeferred<Unit>()
        val retryLoadRelease = CompletableDeferred<Unit>()
        var fileLoadCalls = 0
        val lazyDiff = AidenGitDiff(displayPath = "a.swift", diff = "+lazy", truncated = false)
        val transport = FakeComparisonTransport(
            load = { _, _, _ -> data },
            loadFile = { _, _, _ ->
                fileLoadCalls += 1
                when (fileLoadCalls) {
                    1 -> {
                        firstLoadStarted.complete(Unit)
                        firstLoadRelease.await()
                        throw IllegalStateException("No diff")
                    }
                    else -> {
                        retryLoadStarted.complete(Unit)
                        retryLoadRelease.await()
                        lazyDiff
                    }
                }
            }
        )
        val controller = AidenGitComparisonController(transport, "ws-1", "main", "feature", comparisonFallbackError)
        controller.load()

        val emissions = mutableListOf<AidenGitComparisonState>()
        val collector = launch(start = CoroutineStart.UNDISPATCHED) {
            controller.state.collect { state -> emissions += state }
        }
        try {
            val firstToggle = async { controller.toggleFile("a") }
            firstLoadStarted.await()
            assertTrue("a" in controller.currentState.expandedFileIds)
            assertEquals(setOf("a"), controller.currentState.loadingDiffIds)
            assertEquals(setOf("a"), controller.state.value.loadingDiffIds)
            yield()
            assertTrue(emissions.any { it.loadingDiffIds == setOf("a") && "a" in it.expandedFileIds })

            firstLoadRelease.complete(Unit)
            firstToggle.await()
            assertEquals("No diff", controller.currentState.fileDiffErrors["a"])
            assertTrue(controller.currentState.loadingDiffIds.isEmpty())
            yield()
            emissions.clear()

            val retryToggle = async { controller.retryFileDiff("a") }
            retryLoadStarted.await()
            assertEquals(setOf("a"), controller.currentState.loadingDiffIds)
            assertTrue(controller.currentState.fileDiffErrors.isEmpty())
            yield()
            assertTrue(
                emissions.any {
                    it.loadingDiffIds == setOf("a") &&
                        "a" in it.expandedFileIds &&
                        it.fileDiffErrors.isEmpty()
                }
            )

            retryLoadRelease.complete(Unit)
            retryToggle.await()
            assertEquals(lazyDiff, controller.currentState.data?.files?.first { it.file.id == "a" }?.diff)
            assertTrue(controller.currentState.loadingDiffIds.isEmpty())
            yield()
            assertTrue(
                emissions.any { state ->
                    state.loadingDiffIds.isEmpty() &&
                        state.data?.files?.firstOrNull { it.file.id == "a" }?.diff == lazyDiff
                }
            )
        } finally {
            collector.cancel()
        }
    }

    @Test
    fun comparisonRejectsStaleFileDiffAfterAnotherComparisonLoads() = runBlocking {
        val firstData = comparisonData(withDiffForA = false)
        val secondData = AidenGitComparisonData.from(
            AidenGitComparison(
                comparisonId = "cmp-2",
                base = "main",
                head = "feature",
                files = listOf(file("a", additions = 4, deletions = 1))
            )
        )
        val fileLoadStarted = CompletableDeferred<Unit>()
        val fileLoadRelease = CompletableDeferred<Unit>()
        var comparisonLoads = 0
        val transport = FakeComparisonTransport(
            load = { _, _, _ ->
                comparisonLoads += 1
                if (comparisonLoads == 1) firstData else secondData
            },
            loadFile = { _, _, _ ->
                fileLoadStarted.complete(Unit)
                fileLoadRelease.await()
                AidenGitDiff(displayPath = "a.swift", diff = "+stale", truncated = false)
            }
        )
        val controller = AidenGitComparisonController(transport, "ws-1", "main", "feature", comparisonFallbackError)
        controller.load()

        val staleToggle = launch { controller.toggleFile("a") }
        fileLoadStarted.await()
        assertEquals(setOf("a"), controller.currentState.loadingDiffIds)

        controller.load()
        assertEquals("cmp-2", controller.currentState.data?.comparisonId)
        assertTrue(controller.currentState.loadingDiffIds.isEmpty())

        fileLoadRelease.complete(Unit)
        staleToggle.join()

        assertEquals("cmp-2", controller.currentState.data?.comparisonId)
        assertNull(controller.currentState.data?.files?.first { it.file.id == "a" }?.diff)
        assertTrue(controller.currentState.loadingDiffIds.isEmpty())
        assertTrue(controller.currentState.missingDiffIds.isEmpty())
        assertTrue(controller.currentState.fileDiffErrors.isEmpty())
    }

    @Test
    fun comparisonRejectsStaleFileDiffErrorAfterAnotherComparisonLoads() = runBlocking {
        val firstData = comparisonData(withDiffForA = false)
        val secondData = AidenGitComparisonData.from(
            AidenGitComparison(
                comparisonId = "cmp-2",
                base = "main",
                head = "feature",
                files = listOf(file("b", additions = 2, deletions = 0))
            )
        )
        val fileLoadStarted = CompletableDeferred<Unit>()
        val fileLoadRelease = CompletableDeferred<Unit>()
        var comparisonLoads = 0
        val transport = FakeComparisonTransport(
            load = { _, _, _ ->
                comparisonLoads += 1
                if (comparisonLoads == 1) firstData else secondData
            },
            loadFile = { _, _, _ ->
                fileLoadStarted.complete(Unit)
                fileLoadRelease.await()
                throw IllegalStateException("Stale diff failure")
            }
        )
        val controller = AidenGitComparisonController(transport, "ws-1", "main", "feature", comparisonFallbackError)
        controller.load()

        val staleToggle = launch { controller.toggleFile("a") }
        fileLoadStarted.await()
        assertEquals(setOf("a"), controller.currentState.loadingDiffIds)

        controller.load()
        assertEquals("cmp-2", controller.currentState.data?.comparisonId)
        assertTrue(controller.currentState.expandedFileIds.isEmpty())

        fileLoadRelease.complete(Unit)
        staleToggle.join()

        assertEquals("cmp-2", controller.currentState.data?.comparisonId)
        assertTrue(controller.currentState.loadingDiffIds.isEmpty())
        assertTrue(controller.currentState.missingDiffIds.isEmpty())
        assertTrue(controller.currentState.fileDiffErrors.isEmpty())
    }

    @Test
    fun comparisonUsesInjectedFallbackMessageForSilentFailure() = runBlocking {
        val transport = FakeComparisonTransport(load = { _, _, _ -> throw IllegalStateException() })
        val controller = AidenGitComparisonController(
            transport,
            "ws-1",
            "main",
            "feature",
            fallbackErrorMessage = "Localized comparison error"
        )
        controller.load()
        assertEquals("Localized comparison error", controller.currentState.errorMessage)
    }

    @Test
    fun comparisonDataFromMapsDiffsAndReportsEmptyAndBinaryTotals() {
        val binary = file("logo", additions = null, deletions = null)
        val comparison = AidenGitComparison(
            comparisonId = "cmp-2",
            base = "main",
            head = "feature",
            files = listOf(binary)
        )
        val diffs = mapOf(
            "logo" to AidenGitDiff(
                displayPath = "logo.png",
                diff = "Binary files differ",
                truncated = true
            )
        )
        val data = AidenGitComparisonData.from(comparison, diffs)
        assertEquals("cmp-2", data.comparisonId)
        assertEquals("main", data.base)
        assertEquals("feature", data.head)
        assertEquals("logo.png", data.files.single().diff?.displayPath)
        assertNull(data.totals)

        val empty = AidenGitComparisonData.from(
            AidenGitComparison(comparisonId = "cmp-3", base = "main", head = "feature", files = emptyList())
        )
        assertTrue(empty.files.isEmpty())
        assertNull(empty.totals)
    }

    // MARK: Chat rename validator and controller

    @Test
    fun renameValidatorTrimsWhitespaceAndRejectsBlankOrUnchangedTitles() {
        val changed = AidenChatRenameValidator.validate("  New title  ", "Old title")
        assertEquals("New title", changed.cleanedTitle)
        assertNull(changed.issue)
        assertTrue(changed.isValid)
        assertTrue(changed.canSave)

        val blank = AidenChatRenameValidator.validate("  \n\t  ", "Old title")
        assertEquals("", blank.cleanedTitle)
        assertEquals(AidenChatRenameValidator.Issue.BLANK, blank.issue)
        assertFalse(blank.canSave)

        val unchanged = AidenChatRenameValidator.validate("Old title", "Old title")
        assertEquals(AidenChatRenameValidator.Issue.UNCHANGED, unchanged.issue)
        assertFalse(unchanged.canSave)

        val unchangedAfterTrim = AidenChatRenameValidator.validate("  Old title  ", "Old title")
        assertEquals(AidenChatRenameValidator.Issue.UNCHANGED, unchangedAfterTrim.issue)
        assertFalse(unchangedAfterTrim.canSave)

        val renamed = AidenChatRenameValidator.validate("Renamed", "Old title")
        assertTrue(renamed.isValid)
        assertEquals("Renamed", AidenChatRenameValidator.normalizedTitle("  Renamed "))
        assertEquals(7, AidenChatRenameValidator.characterCount("Renamed"))
    }

    @Test
    fun renameValidatorEnforcesProtocolMaxLengthInUnicodeScalars() {
        val atLimit = "a".repeat(AidenChatRenameValidator.MAX_TITLE_LENGTH)
        assertTrue(AidenChatRenameValidator.canSave(atLimit, "Old title"))
        val overLimit = "a".repeat(AidenChatRenameValidator.MAX_TITLE_LENGTH + 1)
        assertEquals(
            AidenChatRenameValidator.Issue.TOO_LONG,
            AidenChatRenameValidator.validate(overLimit, "Old title").issue
        )
        assertFalse(AidenChatRenameValidator.canSave(overLimit, "Old title"))

        // Emoji are two UTF-16 units but one Unicode scalar, matching host validation.
        val emojiAtLimit = "😀".repeat(AidenChatRenameValidator.MAX_TITLE_LENGTH)
        assertEquals(AidenChatRenameValidator.MAX_TITLE_LENGTH, AidenChatRenameValidator.characterCount(emojiAtLimit))
        assertTrue(AidenChatRenameValidator.canSave(emojiAtLimit, "Old title"))
        val emojiOverLimit = "😀".repeat(AidenChatRenameValidator.MAX_TITLE_LENGTH + 1)
        assertEquals(
            AidenChatRenameValidator.Issue.TOO_LONG,
            AidenChatRenameValidator.validate(emojiOverLimit, "Old title").issue
        )
    }

    private fun renamedChat(title: String): AidenChat = AidenChat(
        id = "chat-1",
        workspaceId = "ws-1",
        title = title,
        messages = emptyList(),
        createdAt = Instant.parse("2026-01-01T00:00:00Z"),
        updatedAt = Instant.parse("2026-01-01T00:00:01Z"),
        revision = "rev-2"
    )

    @Test
    fun renameControllerTrimsTitleAndCallsTransportOnlyWhenValid() = runBlocking {
        val calls = mutableListOf<Triple<String, String, String>>()
        val transport = AidenChatRenameTransport { chatId, revision, title ->
            calls += Triple(chatId, revision, title)
            renamedChat(title)
        }
        val controller = AidenChatRenameController(transport, "The chat couldn't be renamed.")

        val outcome = controller.rename("chat-1", "rev-1", "Old title", "  New title  ")
        assertTrue(outcome is AidenChatRenameOutcome.Success)
        assertEquals("New title", (outcome as AidenChatRenameOutcome.Success).chat.title)
        assertEquals(listOf(Triple("chat-1", "rev-1", "New title")), calls)

        val blank = controller.rename("chat-1", "rev-1", "Old title", "   ")
        assertEquals(AidenChatRenameOutcome.Invalid(AidenChatRenameValidator.Issue.BLANK), blank)
        val unchanged = controller.rename("chat-1", "rev-1", "Old title", "Old title")
        assertEquals(AidenChatRenameOutcome.Invalid(AidenChatRenameValidator.Issue.UNCHANGED), unchanged)
        assertEquals(1, calls.size)
    }

    @Test
    fun renameControllerReportsTransportFailureAndRethrowsCancellation() = runBlocking {
        val failure = AidenChatRenameController(
            AidenChatRenameTransport { _, _, _ ->
                throw IllegalStateException("The Mac refused the rename.")
            },
            "Localized rename error"
        )
        val outcome = failure.rename("chat-1", "rev-1", "Old title", "New title")
        assertEquals(AidenChatRenameOutcome.Failure("The Mac refused the rename."), outcome)

        val silentFailure = AidenChatRenameController(
            AidenChatRenameTransport { _, _, _ -> throw IllegalStateException() },
            "Localized rename error"
        )
        assertEquals(
            AidenChatRenameOutcome.Failure("Localized rename error"),
            silentFailure.rename("chat-1", "rev-1", "Old title", "New title")
        )

        val cancellation = AidenChatRenameController(
            AidenChatRenameTransport { _, _, _ ->
                throw kotlinx.coroutines.CancellationException("cancelled")
            },
            "Localized rename error"
        )
        var rethrown = false
        try {
            cancellation.rename("chat-1", "rev-1", "Old title", "New title")
        } catch (_: kotlinx.coroutines.CancellationException) {
            rethrown = true
        }
        assertTrue(rethrown)
    }
}
