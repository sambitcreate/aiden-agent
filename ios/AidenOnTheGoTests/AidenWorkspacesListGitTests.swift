import XCTest
@testable import AidenOnTheGo

/// The Workspaces list's row line and placeholders, and the Git review's
/// commit scope, totals and diff lines, plus the demo Mac's Git answering a
/// whole review → diff → commit → compare → push pass through the real model.
@MainActor
final class AidenWorkspacesListGitTests: XCTestCase {
    // MARK: Workspaces list

    func testRowLineNamesTheBranchAndHowManyFilesChanged() {
        XCTAssertEqual(AidenWorkspaceRowDetail.text(branch: "main", uncommitted: 3, fallback: "Ask"), "main · 3 changes")
        XCTAssertEqual(AidenWorkspaceRowDetail.text(branch: "main", uncommitted: 1, fallback: "Ask"), "main · 1 change")
        // A clean branch is just its name; a count it doesn't know isn't zero.
        XCTAssertEqual(AidenWorkspaceRowDetail.text(branch: "feature/x", uncommitted: 0, fallback: "Ask"), "feature/x")
        XCTAssertEqual(AidenWorkspaceRowDetail.text(branch: "feature/x", uncommitted: nil, fallback: "Ask"), "feature/x")
        // A folder that isn't a repository says what it is allowed to do instead.
        XCTAssertEqual(AidenWorkspaceRowDetail.text(branch: nil, uncommitted: 4, fallback: "Ask"), "Ask")
        XCTAssertEqual(AidenWorkspaceRowDetail.text(branch: "  \n", uncommitted: 4, fallback: "Ask"), "Ask")
    }

    func testOnlyTheActiveListWaitsOnTheComputerWithSkeletons() {
        typealias Placeholder = AidenWorkspacesListPlaceholder
        XCTAssertEqual(
            Placeholder.resolve(scope: .active, connectionState: .connecting, hasLoadedWorkspaces: false, rowCount: 0),
            .loading
        )
        // Archive state lives on the phone, so it never shows a skeleton.
        XCTAssertEqual(
            Placeholder.resolve(scope: .archived, connectionState: .connecting, hasLoadedWorkspaces: false, rowCount: 0),
            .empty(.archived)
        )
        // A reconnect after the first list keeps the list's own empty state.
        XCTAssertEqual(
            Placeholder.resolve(scope: .active, connectionState: .connecting, hasLoadedWorkspaces: true, rowCount: 0),
            .empty(.active)
        )
        XCTAssertEqual(
            Placeholder.resolve(scope: .active, connectionState: .connected, hasLoadedWorkspaces: false, rowCount: 0),
            .empty(.active)
        )
        XCTAssertEqual(
            Placeholder.resolve(scope: .active, connectionState: .connecting, hasLoadedWorkspaces: false, rowCount: 2),
            .none
        )
    }

    // MARK: Commit scope

    private func file(_ id: String, staged: Bool?, additions: Int? = 1, deletions: Int? = 0) -> AidenGitFile {
        AidenGitFile(id: id, displayPath: "\(id).swift", status: .modified, staged: staged, additions: additions, deletions: deletions)
    }

    func testStagedScopeTakesOnlyStagedFilesAndSaysWhatItLeavesOut() {
        let files = [file("a", staged: true), file("b", staged: false), file("c", staged: nil)]
        XCTAssertEqual(AidenGitCommitScope.staged.includedIds(in: files), ["a"])
        XCTAssertEqual(AidenGitCommitScope.all.includedIds(in: files), ["a", "b", "c"])
        XCTAssertNotNil(AidenGitCommitScope.staged.notice(for: files))
        XCTAssertNil(AidenGitCommitScope.all.notice(for: files))
        XCTAssertTrue(AidenGitCommitScope.staged.stagedOnly)
        XCTAssertFalse(AidenGitCommitScope.all.stagedOnly)
    }

    func testStagedScopeFallsBackToEveryChangeWhenNothingIsStaged() {
        let files = [file("a", staged: false), file("b", staged: nil)]
        XCTAssertEqual(AidenGitCommitScope.resolved(.staged, for: files), .all)
        XCTAssertEqual(AidenGitCommitScope.staged.includedIds(in: files), ["a", "b"])
        XCTAssertNil(AidenGitCommitScope.staged.notice(for: files))
        XCTAssertEqual(AidenGitCommitScope.resolved(.staged, for: [file("a", staged: true)]), .staged)
    }

    // MARK: Review screen

    func testCommitCountsFilesByTheirIdNotTheirPath() {
        let files = [AidenGitReviewFile(file("file_a", staged: true))]
        XCTAssertTrue(AidenGitReviewScreen.canCommit(message: "Fix", included: ["file_a"], files: files))
        XCTAssertFalse(AidenGitReviewScreen.canCommit(message: "Fix", included: ["file_a.swift"], files: files))
    }

    func testTotalsSkipFilesWithoutCountsAndNeverShowAnInventedZero() {
        let binary = AidenGitReviewFile(file("logo", staged: nil, additions: nil, deletions: nil))
        XCTAssertNil(AidenGitReviewScreen.totals(of: [binary]))
        XCTAssertNil(AidenGitReviewScreen.totals(of: []))
        let counted = AidenGitReviewFile(file("a", staged: nil, additions: 7, deletions: 2))
        let addedOnly = AidenGitReviewFile(file("b", staged: nil, additions: 5, deletions: nil))
        let totals = AidenGitReviewScreen.totals(of: [binary, counted, addedOnly])
        XCTAssertEqual(totals?.additions, 12)
        XCTAssertEqual(totals?.deletions, 2)
    }

    func testOnlyWholeFileChangesAndConflictsAreColoured() {
        let tone = { (status: AidenGitFileStatus) in
            AidenGitReviewFile(AidenGitFile(id: "f", displayPath: "f", status: status, staged: nil, additions: nil, deletions: nil)).change.tone
        }
        XCTAssertEqual(tone(.modified), .neutral)
        XCTAssertEqual(tone(.renamed), .neutral)
        XCTAssertEqual(tone(.added), .success)
        XCTAssertEqual(tone(.untracked), .success)
        XCTAssertEqual(tone(.deleted), .danger)
        XCTAssertEqual(tone(.conflicted), .warning)
    }

    // MARK: Diff lines

    func testDiffHeadersAreNotMistakenForChangedLines() {
        let diff = """
        diff --git a/notes.md b/notes.md
        index 3b18e51..a9c4f1e 100644
        --- a/notes.md
        +++ b/notes.md
        @@ -1,3 +1,3 @@
         # Notes
        --- old rule
        +++ new rule
        \\ No newline at end of file

        """
        let lines = AidenGitDiffLine.parse(diff)
        XCTAssertEqual(lines.map(\.kind), [.header, .header, .header, .header, .hunk, .context, .removed, .added, .context])
        XCTAssertEqual(lines[5].body, "# Notes")
        XCTAssertEqual(lines[6].body, "-- old rule")
        XCTAssertEqual(lines[7].body, "++ new rule")
        // A line without a marker keeps every character.
        XCTAssertEqual(lines[8].body, "\\ No newline at end of file")
        XCTAssertEqual(lines[2].body, "--- a/notes.md")
    }

    func testDiffWithoutHeadersStillSortsItsLines() {
        let lines = AidenGitDiffLine.parse("+added\n-removed\n kept")
        XCTAssertEqual(lines.map(\.kind), [.added, .removed, .context])
        XCTAssertEqual(lines.map(\.body), ["added", "removed", "kept"])
        XCTAssertTrue(AidenGitDiffLine.parse("").isEmpty)
    }

    // MARK: Demo Git

    /// The demo Mac's Git agrees with itself the way a real one's would:
    /// every file's diff opens and has as many added and removed lines as the
    /// review counted, and commit, compare and push all go through.
    func testDemoGitAnswersAWholeReviewCommitCompareAndPush() async throws {
        let responder = AidenDemoResponder()
        let coordinator = AidenDemoHosts.coordinator(.full, responder: responder)
        let installation = try XCTUnwrap(coordinator.installationStore.installations.first)
        let client = AidenRemoteClient(
            endpoint: installation.endpoint,
            credential: "demo-test-credential",
            session: responder.session
        )
        let workspace = AidenDemoFull.gitWorkspaceId
        let model = AidenWorkspaceGitModel()

        await model.refresh(client: client, workspaceId: workspace, isCurrent: { true })
        XCTAssertNil(model.errorMessage)
        let files = try XCTUnwrap(model.review?.files)
        XCTAssertEqual(files.count, 2)
        XCTAssertTrue(model.canCommitReviewedChanges)
        XCTAssertTrue(AidenGitCommitScope.hasStagedFiles(files), "the demo shows the staged-only choice")

        for file in files {
            await model.diff(client: client, workspaceId: workspace, file: file, isCurrent: { true })
            let shown = try XCTUnwrap(model.selectedDiff, file.displayPath)
            XCTAssertEqual(shown.displayPath, file.displayPath)
            let lines = AidenGitDiffLine.parse(shown.diff)
            XCTAssertEqual(lines.filter { $0.kind == .added }.count, file.additions, file.displayPath)
            XCTAssertEqual(lines.filter { $0.kind == .removed }.count, file.deletions, file.displayPath)
        }

        await model.commit(client: client, workspaceId: workspace, message: "Retry uploads", stagedOnly: false, isCurrent: { true })
        XCTAssertNil(model.errorMessage)
        XCTAssertFalse(model.canRetryPendingMutation)
        XCTAssertNotNil(model.lastMessage)

        await model.compare(client: client, workspaceId: workspace, baseRef: "main", isCurrent: { true })
        let comparison = try XCTUnwrap(model.comparison)
        XCTAssertEqual(comparison.base, "main")
        XCTAssertEqual(comparison.head, model.review?.branch)
        XCTAssertTrue(Set(files.map(\.displayPath)).isSubset(of: Set(comparison.files.map(\.displayPath))))
        for file in comparison.files {
            await model.diff(client: client, workspaceId: workspace, file: file, comparisonMode: true, isCurrent: { true })
            XCTAssertEqual(model.selectedDiff?.displayPath, file.displayPath)
        }

        await model.preparePush(client: client, workspaceId: workspace, isCurrent: { true })
        XCTAssertEqual(model.pushCapability?.allowed, true)
        model.lastMessage = nil
        await model.push(client: client, workspaceId: workspace, isCurrent: { true })
        XCTAssertNil(model.errorMessage)
        XCTAssertNotNil(model.lastMessage)
    }
}
