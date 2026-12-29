package sbtbiswas.AidenOnTheGo

import kotlinx.coroutines.runBlocking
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
        assertNotNull(AidenGitCommitScope.STAGED_ONLY.notice(files))
        assertNull(AidenGitCommitScope.ALL_CHANGES.notice(files))
        assertTrue(AidenGitCommitScope.STAGED_ONLY.stagedOnly)
        assertFalse(AidenGitCommitScope.ALL_CHANGES.stagedOnly)
        assertFalse(AidenGitCommitScope.SELECTED_FILES.stagedOnly)
        assertEquals("2 unstaged files are left out. Change this in More.", AidenGitCommitScope.STAGED_ONLY.notice(files))
        assertEquals(
            "1 unstaged file is left out. Change this in More.",
            AidenGitCommitScope.STAGED_ONLY.notice(listOf(file("a", staged = true), file("b", staged = false)))
        )
    }

    @Test
    fun stagedScopeFallsBackToEveryChangeWhenNothingIsStaged() {
        val files = listOf(file("a", staged = false), file("b", staged = null))
        assertEquals(AidenGitCommitScope.ALL_CHANGES, AidenGitCommitScope.resolved(AidenGitCommitScope.STAGED_ONLY, files))
        assertEquals(setOf("a", "b"), AidenGitCommitScope.STAGED_ONLY.includedIds(files))
        assertNull(AidenGitCommitScope.STAGED_ONLY.notice(files))
        assertEquals(
            AidenGitCommitScope.STAGED_ONLY,
            AidenGitCommitScope.resolved(AidenGitCommitScope.STAGED_ONLY, listOf(file("a", staged = true)))
        )
    }

    @Test
    fun selectedScopeTracksFilesAndNeverFallsBackToEveryChange() {
        val files = listOf(file("a", staged = false), file("b", staged = true))
        assertEquals(setOf("b"), AidenGitCommitScope.SELECTED_FILES.includedIds(files, setOf("b")))
        assertEquals("1 file is left out. Change this in More.", AidenGitCommitScope.SELECTED_FILES.notice(files, setOf("b")))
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
        assertEquals("1 unstaged file is left out. Change this in More.", selection.notice(files))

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
    fun reviewFileChangesCarryIosTitlesAndTones() {
        fun change(status: AidenGitFileStatus): AidenGitReviewFile.Change =
            AidenGitReviewFile.from(file("f", status = status)).change

        assertEquals("Added", change(AidenGitFileStatus.ADDED).title)
        assertEquals(AidenGitReviewTone.SUCCESS, change(AidenGitFileStatus.ADDED).tone)
        assertEquals("Modified", change(AidenGitFileStatus.MODIFIED).title)
        assertEquals(AidenGitReviewTone.NEUTRAL, change(AidenGitFileStatus.MODIFIED).tone)
        assertEquals("Deleted", change(AidenGitFileStatus.DELETED).title)
        assertEquals(AidenGitReviewTone.DANGER, change(AidenGitFileStatus.DELETED).tone)
        assertEquals("Renamed", change(AidenGitFileStatus.RENAMED).title)
        assertEquals(AidenGitReviewTone.NEUTRAL, change(AidenGitFileStatus.RENAMED).tone)
        assertEquals("New", change(AidenGitFileStatus.UNTRACKED).title)
        assertEquals(AidenGitReviewTone.SUCCESS, change(AidenGitFileStatus.UNTRACKED).tone)
        assertEquals("Conflict", change(AidenGitFileStatus.CONFLICTED).title)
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
        val controller = AidenGitComparisonController(transport, "ws-1", "main", "feature")

        controller.load()

        assertFalse(controller.state.isLoading)
        assertEquals(data, controller.state.data)
        assertNull(controller.state.errorMessage)
        assertEquals(listOf(Triple("ws-1", "main", "feature")), transport.loadCalls)
        assertEquals(4, controller.state.data?.totals?.additions)
        assertEquals(1, controller.state.data?.totals?.deletions)
        assertEquals("a.swift", controller.state.data?.files?.first()?.diff?.displayPath)
        assertNull(controller.state.data?.files?.last()?.diff)
    }

    @Test
    fun comparisonTogglesLoadedFilesAndLoadsLazyDiffs() = runBlocking {
        val data = comparisonData(withDiffForA = false)
        val lazyDiff = AidenGitDiff(displayPath = "a.swift", diff = "+lazy", truncated = true)
        val transport = FakeComparisonTransport(
            load = { _, _, _ -> data },
            loadFile = { _, _, fileId -> if (fileId == "a") lazyDiff else null }
        )
        val controller = AidenGitComparisonController(transport, "ws-1", "main", "feature")
        controller.load()
        controller.toggleFile("a")

        assertEquals(setOf("a"), controller.state.expandedFileIds)
        assertTrue(controller.state.loadingDiffIds.isEmpty())
        assertTrue(controller.state.missingDiffIds.isEmpty())
        assertEquals(lazyDiff, controller.state.data?.files?.first { it.file.id == "a" }?.diff)
        assertEquals(listOf(Triple("ws-1", "cmp-1", "a")), transport.fileLoadCalls)

        controller.toggleFile("a")
        assertTrue(controller.state.expandedFileIds.isEmpty())

        controller.toggleFile("b")
        assertEquals(setOf("b"), controller.state.expandedFileIds)
        assertEquals(setOf("b"), controller.state.missingDiffIds)
        assertTrue(controller.state.loadingDiffIds.isEmpty())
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
        val controller = AidenGitComparisonController(transport, "ws-1", "main", "feature")
        controller.load()

        controller.toggleFile("a")
        assertEquals("No diff", controller.state.fileDiffErrors["a"])
        assertTrue("a" in controller.state.expandedFileIds)

        failure = null
        response = AidenGitDiff(displayPath = "a.swift", diff = "+fixed", truncated = false)
        controller.retryFileDiff("a")
        assertNull(controller.state.fileDiffErrors["a"])
        assertEquals(response, controller.state.data?.files?.first { it.file.id == "a" }?.diff)
        assertEquals(2, transport.fileLoadCalls.size)
    }

    @Test
    fun comparisonFailureRetainsErrorUntilRetrySucceeds() = runBlocking {
        var fail = true
        val data = comparisonData()
        val transport = FakeComparisonTransport(load = { _, _, _ ->
            if (fail) throw IllegalStateException("Offline") else data
        })
        val controller = AidenGitComparisonController(transport, "ws-1", "main", "feature")

        controller.load()
        assertFalse(controller.state.isLoading)
        assertNull(controller.state.data)
        assertEquals("Offline", controller.state.errorMessage)

        fail = false
        controller.retry()
        assertNull(controller.state.errorMessage)
        assertEquals(data, controller.state.data)
        assertEquals(2, transport.loadCalls.size)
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
        val controller = AidenChatRenameController(transport)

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
        val failure = AidenChatRenameController(AidenChatRenameTransport { _, _, _ ->
            throw IllegalStateException("The Mac refused the rename.")
        })
        val outcome = failure.rename("chat-1", "rev-1", "Old title", "New title")
        assertEquals(AidenChatRenameOutcome.Failure("The Mac refused the rename."), outcome)

        val cancellation = AidenChatRenameController(AidenChatRenameTransport { _, _, _ ->
            throw kotlinx.coroutines.CancellationException("cancelled")
        })
        var rethrown = false
        try {
            cancellation.rename("chat-1", "rev-1", "Old title", "New title")
        } catch (_: kotlinx.coroutines.CancellationException) {
            rethrown = true
        }
        assertTrue(rethrown)
    }
}
