import XCTest
@testable import AidenOnTheGo

/// The Workspaces list's row line and placeholders, and the Git review's
/// commit scope, totals and diff lines, plus the demo Mac's Git answering a
/// whole review → diff → commit → compare → push pass through the real model.
@MainActor
final class AidenWorkspacesListGitTests: XCTestCase {
    // MARK: Workspaces list

    func testRowLineNamesTheBranchAndHowManyFilesChanged() {
        XCTAssertEqual(
            AidenWorkspaceRowDetail.text(branch: "main", uncommitted: 3, fallback: "Ask"), "main · 3 changes")
        XCTAssertEqual(AidenWorkspaceRowDetail.text(branch: "main", uncommitted: 1, fallback: "Ask"), "main · 1 change")
        // A clean branch is just its name; a count it doesn't know isn't zero.
        XCTAssertEqual(AidenWorkspaceRowDetail.text(branch: "feature/x", uncommitted: 0, fallback: "Ask"), "feature/x")
        XCTAssertEqual(
            AidenWorkspaceRowDetail.text(branch: "feature/x", uncommitted: nil, fallback: "Ask"), "feature/x")
        // A folder that isn't a repository says what it is allowed to do instead.
        XCTAssertEqual(AidenWorkspaceRowDetail.text(branch: nil, uncommitted: 4, fallback: "Ask"), "Ask")
        XCTAssertEqual(AidenWorkspaceRowDetail.text(branch: "  \n", uncommitted: 4, fallback: "Ask"), "Ask")
    }

    func testTheListWaitsOnTheComputerWithSkeletonsOnlyWhileRowsAreOnTheirWay() {
        typealias Placeholder = AidenWorkspacesListPlaceholder
        XCTAssertEqual(
            Placeholder.resolve(scope: .active, connectionState: .connecting, hasLoadedWorkspaces: false, rowCount: 0),
            .loading
        )
        // Nothing archived on this phone: Archived is empty however the
        // computer is doing.
        XCTAssertEqual(
            Placeholder.resolve(
                scope: .archived, connectionState: .connecting, hasLoadedWorkspaces: false, rowCount: 0),
            .empty(.archived)
        )
        // Archived ids on the phone name rows the computer's list still has
        // to bring, so Archived waits for it too.
        XCTAssertEqual(
            Placeholder.resolve(
                scope: .archived, connectionState: .connecting, hasLoadedWorkspaces: false, rowCount: 0,
                hasArchivedWorkspaces: true
            ),
            .loading
        )
        XCTAssertEqual(
            Placeholder.resolve(
                scope: .archived, connectionState: .connected, hasLoadedWorkspaces: true, rowCount: 0,
                hasArchivedWorkspaces: true
            ),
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

    func testSeveralMachinesShowSkeletonsWhileAnyIsStillBringingItsList() {
        typealias Placeholder = AidenWorkspacesListPlaceholder
        let studioConnecting = Placeholder.HostLoad(connectionState: .connecting, hasLoadedWorkspaces: false)
        let laptopConnecting = Placeholder.HostLoad(connectionState: .connecting, hasLoadedWorkspaces: false)
        let studioEmpty = Placeholder.HostLoad(connectionState: .connected, hasLoadedWorkspaces: false)
        let laptopOffline = Placeholder.HostLoad(
            connectionState: .offline(message: "Asleep"), hasLoadedWorkspaces: false)
        // A cold launch with two Macs: skeletons, not "No Workspaces".
        XCTAssertEqual(
            Placeholder.resolve(scope: .active, hosts: [studioConnecting, laptopConnecting], rowCount: 0), .loading)
        // One answered with nothing while the other is still connecting.
        XCTAssertEqual(
            Placeholder.resolve(scope: .active, hosts: [studioEmpty, laptopConnecting], rowCount: 0), .loading)
        // Every machine has answered or can't: the list is empty.
        XCTAssertEqual(
            Placeholder.resolve(scope: .active, hosts: [studioEmpty, laptopOffline], rowCount: 0), .empty(.active))
        XCTAssertEqual(
            Placeholder.resolve(scope: .active, hosts: [studioConnecting, laptopOffline], rowCount: 3), .none)
    }

    // MARK: Commit scope

    private func file(_ id: String, staged: Bool?, additions: Int? = 1, deletions: Int? = 0) -> AidenGitFile {
        AidenGitFile(
            id: id, displayPath: "\(id).swift", status: .modified, staged: staged, additions: additions,
            deletions: deletions)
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
            AidenGitReviewFile(
                AidenGitFile(id: "f", displayPath: "f", status: status, staged: nil, additions: nil, deletions: nil)
            ).change.tone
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
        XCTAssertEqual(
            lines.map(\.kind), [.header, .header, .header, .header, .hunk, .context, .removed, .added, .context])
        XCTAssertEqual(lines[5].body, "# Notes")
        XCTAssertEqual(lines[6].body, "-- old rule")
        XCTAssertEqual(lines[7].body, "++ new rule")
        // A line without a marker keeps every character.
        XCTAssertEqual(lines[8].body, "\\ No newline at end of file")
        XCTAssertEqual(lines[2].body, "--- a/notes.md")
    }

    /// Plain `diff -u` output of several files has no "diff --git" lines;
    /// the second file's headers still read as headers once the first
    /// file's hunk has used up the lines it declared.
    func testASecondFileWithoutAGitSeparatorStartsWithHeaders() {
        let diff = """
            --- a/one.txt
            +++ b/one.txt
            @@ -1,2 +1,2 @@
             kept
            -old
            +new
            --- a/two.txt
            +++ b/two.txt
            @@ -1 +1,2 @@
             first
            +second
            """
        let lines = AidenGitDiffLine.parse(diff)
        XCTAssertEqual(
            lines.map(\.kind),
            [.header, .header, .hunk, .context, .removed, .added, .header, .header, .hunk, .context, .added]
        )
    }

    func testDiffWithoutHeadersStillSortsItsLines() {
        let lines = AidenGitDiffLine.parse("+added\n-removed\n kept")
        XCTAssertEqual(lines.map(\.kind), [.added, .removed, .context])
        XCTAssertEqual(lines.map(\.body), ["added", "removed", "kept"])
        XCTAssertTrue(AidenGitDiffLine.parse("").isEmpty)
    }

    // MARK: Git model

    private struct DemoGit {
        let responder: AidenDemoResponder
        let instanceId: String
        let client: AidenRemoteClient
        let root = "/workspaces/\(AidenDemoFull.gitWorkspaceId)/git"
        let workspace = AidenDemoFull.gitWorkspaceId
    }

    private func demoGit() throws -> DemoGit {
        let responder = AidenDemoResponder()
        let coordinator = AidenDemoHosts.coordinator(.full, responder: responder)
        let installation = try XCTUnwrap(coordinator.installationStore.installations.first)
        let client = AidenRemoteClient(
            endpoint: installation.endpoint, credential: "demo-test-credential", session: responder.session)
        return DemoGit(responder: responder, instanceId: installation.id, client: client)
    }

    private func waitUntil(_ what: String, _ condition: () -> Bool) async throws {
        let deadline = ContinuousClock.now + .seconds(5)
        while !condition() {
            guard ContinuousClock.now < deadline else { return XCTFail("Timed out: \(what)") }
            try await Task.sleep(for: .milliseconds(10))
        }
    }

    /// Tapping one file and then another shows the second file's diff
    /// whichever answer arrives last, and a diff that lands after its sheet
    /// was closed never opens.
    func testOnlyTheNewestDiffRequestIsShown() async throws {
        let git = try demoGit()
        let model = AidenWorkspaceGitModel()
        await model.refresh(client: git.client, workspaceId: git.workspace, isCurrent: { true })
        let files = try XCTUnwrap(model.review?.files)
        XCTAssertEqual(files.count, 2)
        func asked() -> Int {
            git.responder.requests(instanceId: git.instanceId).filter { $0 == "POST \(git.root)/diff" }.count
        }

        // The first file's answer is parked behind its own hold, the second
        // file's behind a newer one, so the first answer lands last.
        let releaseFirst = git.responder.hold(instanceId: git.instanceId, path: "\(git.root)/diff")
        let first = Task {
            await model.diff(client: git.client, workspaceId: git.workspace, file: files[0], isCurrent: { true })
        }
        try await waitUntil("the first diff asks") { asked() == 1 }
        let releaseSecond = git.responder.hold(instanceId: git.instanceId, path: "\(git.root)/diff")
        let second = Task {
            await model.diff(client: git.client, workspaceId: git.workspace, file: files[1], isCurrent: { true })
        }
        try await waitUntil("the second diff asks") { asked() == 2 }
        releaseSecond()
        await second.value
        XCTAssertEqual(model.selectedDiff?.displayPath, files[1].displayPath)
        releaseFirst()
        await first.value
        XCTAssertEqual(
            model.selectedDiff?.displayPath, files[1].displayPath, "An older tap's late diff replaced the newer one")

        model.dismissDiff()
        let closing = git.responder.hold(instanceId: git.instanceId, path: "\(git.root)/diff")
        let late = Task {
            await model.diff(client: git.client, workspaceId: git.workspace, file: files[0], isCurrent: { true })
        }
        try await waitUntil("the late diff asks") { asked() == 3 }
        model.dismissDiff()
        closing()
        await late.value
        XCTAssertNil(model.selectedDiff, "A diff that arrived after its sheet closed opened anyway")
    }

    /// A commit the computer made counts as made even when the refresh after
    /// it fails, so the page can clear the message it committed.
    func testACommitReportsSuccessEvenWhenTheRefreshAfterItFails() async throws {
        let git = try demoGit()
        let model = AidenWorkspaceGitModel()
        await model.refresh(client: git.client, workspaceId: git.workspace, isCurrent: { true })
        XCTAssertTrue(model.canCommitReviewedChanges)

        git.responder.fail(instanceId: git.instanceId, path: "\(git.root)/review", code: .notConnectedToInternet)
        let committed = await model.commit(
            client: git.client, workspaceId: git.workspace, message: "Retry uploads", stagedOnly: false,
            isCurrent: { true }
        )
        XCTAssertTrue(committed)
        XCTAssertNotNil(model.errorMessage, "The failed refresh said nothing")
        XCTAssertFalse(model.canRetryPendingMutation, "A finished commit was kept for a retry")
    }

    /// A review that couldn't be read keeps saying so after its alert is
    /// dismissed, and the next successful read clears it.
    func testAReviewThatFailedToLoadIsUnavailableUntilARetryWorks() async throws {
        let git = try demoGit()
        let model = AidenWorkspaceGitModel()
        git.responder.fail(instanceId: git.instanceId, path: "\(git.root)/review", code: .notConnectedToInternet)
        await model.refresh(client: git.client, workspaceId: git.workspace, isCurrent: { true })
        XCTAssertNil(model.review)
        XCTAssertNotNil(model.loadFailure)
        model.errorMessage = nil
        XCTAssertNotNil(model.loadFailure, "Dismissing the alert forgot that the review never arrived")

        let fresh = try demoGit()
        await model.refresh(client: fresh.client, workspaceId: fresh.workspace, isCurrent: { true })
        XCTAssertNotNil(model.review)
        XCTAssertNil(model.loadFailure)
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

        await model.commit(
            client: client, workspaceId: workspace, message: "Retry uploads", stagedOnly: false, isCurrent: { true })
        XCTAssertNil(model.errorMessage)
        XCTAssertFalse(model.canRetryPendingMutation)
        XCTAssertNotNil(model.lastMessage)

        await model.compare(client: client, workspaceId: workspace, baseRef: "main", isCurrent: { true })
        let comparison = try XCTUnwrap(model.comparison)
        XCTAssertEqual(comparison.base, "main")
        XCTAssertEqual(comparison.head, model.review?.branch)
        XCTAssertTrue(Set(files.map(\.displayPath)).isSubset(of: Set(comparison.files.map(\.displayPath))))
        for file in comparison.files {
            await model.diff(
                client: client, workspaceId: workspace, file: file, comparisonMode: true, isCurrent: { true })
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
