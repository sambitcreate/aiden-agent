import XCTest
@testable import AidenOnTheGo

/// Every state of the workspace screens' machines against every event, with
/// answers that arrive too late and events a state doesn't allow.
final class AidenWorkspaceMachineTests: XCTestCase {
    private func document(_ name: String, _ content: String = "text") -> AidenWorkspaceFileDocument {
        AidenWorkspaceFileDocument(id: name, displayPath: name, content: content, version: content, truncated: false, warning: nil)
    }

    private func workspace(_ id: String) -> AidenWorkspace {
        AidenWorkspace(
            id: id, name: "Name \(id)", permission: .ask, hasFolder: true, isManagedWorktree: false, branchName: nil,
            repositoryName: nil, git: nil, createdAt: .distantPast, updatedAt: .distantPast, revision: "r"
        )
    }

    // MARK: An open file

    func testAnOpenFileMovesEachStateOneWay() {
        typealias Machine = AidenWorkspaceDocumentMachine
        func machine(_ events: Machine.Event...) -> Machine {
            var machine = Machine()
            for event in events { _ = machine.handle(event) }
            return machine
        }
        let a = document("a"), b = document("b"), saved = document("a", "sent")
        let closed = machine()
        let opening = machine(.open)
        let copy = machine(.open, .readSavedCopy(1, a), .readEnded(1))
        let live = machine(.open, .readLive(1, a))
        let saving = machine(.open, .readLive(1, a), .save(draft: "sent"))
        let conflicted = machine(.open, .readLive(1, a), .save(draft: "sent"), .saveFailed(3, .conflict))
        let savingBehindB = machine(.open, .readLive(1, a), .save(draft: "sent"), .open, .readLive(4, b))

        XCTAssertEqual(opening.state.read, .reading(1))
        XCTAssertNil(opening.document)
        XCTAssertTrue(copy.isSavedCopy)
        XCTAssertEqual(copy.state.read, .idle)
        XCTAssertFalse(live.isSavedCopy)
        XCTAssertTrue(saving.isSaving)
        XCTAssertEqual(saving.state.save, .saving(3, opening: 2, sent: "sent"))
        XCTAssertEqual(conflicted.state.save, .conflicted)
        XCTAssertEqual(savingBehindB.document, b)
        XCTAssertTrue(savingBehindB.isSaving)

        // Opening reads, and keeps what is on screen until the answer.
        for var start in [closed, opening, copy, live, saving, conflicted] {
            let before = start.state
            let effects = start.handle(.open)
            guard case .reading(let token) = start.state.read else { return XCTFail("Not reading") }
            XCTAssertEqual(effects, [.read(token)])
            XCTAssertEqual(start.state.page, before.page)
            XCTAssertEqual(start.state.save, before.save)
        }

        // An answer for a file that is no longer being opened changes nothing.
        for var start in [closed, opening, copy, live, saving, conflicted, savingBehindB] {
            let before = start
            XCTAssertEqual(start.handle(.readLive(99, b)), [])
            XCTAssertEqual(start.handle(.readSavedCopy(99, b)), [])
            XCTAssertEqual(start.handle(.readEnded(99)), [])
            XCTAssertEqual(start.handle(.saved(99, b)), [])
            XCTAssertEqual(start.handle(.saveFailed(99, .refused)), [])
            XCTAssertEqual(start, before)
        }

        // The save's own file takes its answer; the words follow.
        var took = saving
        XCTAssertEqual(took.handle(.saved(3, saved)), [.settleDraft(sent: "sent", saved: "sent")])
        XCTAssertEqual(took.document, saved)
        XCTAssertEqual(took.state.save, .idle)
        // Another file on screen doesn't.
        var left = savingBehindB
        XCTAssertEqual(left.handle(.saved(3, saved)), [])
        XCTAssertEqual(left.document, b)
        XCTAssertFalse(left.isSaving)
        var leftRefused = savingBehindB
        XCTAssertEqual(leftRefused.handle(.saveFailed(3, .conflict)), [], "A file that was left said its save failed")
        XCTAssertEqual(leftRefused.state.save, .idle)

        var refused = saving
        XCTAssertEqual(refused.handle(.saveFailed(3, .refused)), [.showSaveFailure(.refused)])
        XCTAssertEqual(refused.state.save, .idle)
        var cancelled = saving
        XCTAssertEqual(cancelled.handle(.saveFailed(3, .cancelled)), [])

        // A conflict ends with the newer version on screen, or another save.
        var reloaded = conflicted
        _ = reloaded.handle(.open)
        XCTAssertEqual(reloaded.state.save, .conflicted, "Asking for the newer version isn't having it")
        XCTAssertEqual(reloaded.handle(.readLive(4, b)), [.setDraft("text")])
        XCTAssertEqual(reloaded.state.save, .idle)
        var again = conflicted
        XCTAssertEqual(again.handle(.save(draft: "sent")), [.write(4, a)])

        _ = AidenMachineTrace.take(from: Machine.self)
        for var start in [closed, opening, copy, saving, savingBehindB] {
            let before = start
            XCTAssertEqual(start.handle(.save(draft: "x")), [])
            XCTAssertEqual(start, before)
        }
        XCTAssertEqual(AidenMachineTrace.take(from: Machine.self).map(\.event), Array(repeating: "save", count: 5))
    }

    // MARK: The tree

    private func index(_ snapshot: String, _ paths: [String], cursor: String? = nil) -> AidenWorkspaceFileIndex {
        AidenWorkspaceFileIndex(
            snapshotId: snapshot,
            entries: paths.map { AidenWorkspaceFileEntry(id: "\(snapshot)-\($0)", displayPath: $0, name: $0, kind: .file, size: nil, language: nil) },
            truncated: false, maxEntries: 4_000, maxDepth: 20, directoryPath: "", nextCursor: cursor
        )
    }

    func testTheTreeMovesEachStateOneWay() {
        typealias Machine = AidenWorkspaceTreeMachine
        func machine(_ events: Machine.Event...) -> Machine {
            var machine = Machine()
            for event in events { _ = machine.handle(event) }
            return machine
        }
        let root = index("root", ["src", "a"], cursor: "more"), fresh = index("fresh", ["src"])
        let none = machine()
        let reading = machine(.load)
        let copyWhileReading = machine(.load, .readSavedCopy(1, root))
        let copy = machine(.load, .readSavedCopy(1, root), .readCancelled(1))
        let live = machine(.load, .readLive(1, root))
        let rereading = machine(.load, .readLive(1, root), .load)
        let paging = machine(.load, .readLive(1, root), .loadPage(folder: "src"))

        XCTAssertFalse(copyWhileReading.isSavedCopy, "It may yet turn live")
        XCTAssertTrue(copy.isSavedCopy)
        XCTAssertFalse(live.isSavedCopy)
        XCTAssertEqual(live.state.folders, ["": .partial(cursor: "more")])

        for var start in [none, copy, live, paging] {
            let before = start.state
            XCTAssertEqual(start.handle(.load).count, 1)
            XCTAssertEqual(start.state.contents, before.contents)
            XCTAssertEqual(start.state.folders, before.folders, "A read that may fail already took the folders")
        }
        for var start in [reading, copyWhileReading, rereading] {
            XCTAssertEqual(start.handle(.load), [], "A second read started")
        }

        // Late answers.
        for var start in [none, reading, copyWhileReading, copy, live, rereading, paging] {
            let before = start
            XCTAssertEqual(start.handle(.readLive(99, fresh)), [])
            XCTAssertEqual(start.handle(.readSavedCopy(99, fresh)), [])
            XCTAssertEqual(start.handle(.readFailed(99)), [])
            XCTAssertEqual(start.handle(.readCancelled(99)), [])
            XCTAssertEqual(start.handle(.pageRead(99, folder: "src", fresh)), [])
            XCTAssertEqual(start.handle(.pageFailed(99, folder: "src")), [])
            XCTAssertEqual(start, before)
        }

        // The saved copy never covers a tree that is there.
        var kept = rereading
        guard case .reading(let token) = kept.state.read else { return XCTFail("Not reading") }
        XCTAssertEqual(kept.handle(.readSavedCopy(token, fresh)), [])
        XCTAssertEqual(kept.index, root)
        XCTAssertEqual(kept.handle(.readFailed(token)), [])
        XCTAssertTrue(kept.isSavedCopy)

        // A new tree closes every folder and drops the page on its way.
        var replaced = paging
        _ = replaced.handle(.load)
        guard case .reading(let second) = replaced.state.read, case .loading(let page)? = replaced.state.folders["src"] else {
            return XCTFail("Not paging under a read")
        }
        XCTAssertEqual(replaced.handle(.readLive(second, fresh)), [.closeAllFolders, .keep(fresh)])
        XCTAssertEqual(replaced.handle(.pageRead(page, folder: "src", index("src", ["src/b"]))), [])
        XCTAssertEqual(replaced.index, fresh)

        // Handles that stopped working take the tree with them.
        for var start in [none, copy, live, paging] {
            let effects = start.handle(.discard)
            XCTAssertEqual(effects.first, .closeAllFolders)
            XCTAssertEqual(effects.count, 2)
            XCTAssertNil(start.index)
        }
        var already = rereading
        XCTAssertEqual(already.handle(.discard), [.closeAllFolders], "The read that is out brings the new tree")

        _ = AidenMachineTrace.take(from: Machine.self)
        for var start in [none, reading, copyWhileReading, copy, rereading] {
            let before = start
            XCTAssertEqual(start.handle(.loadPage(folder: "src")), [])
            XCTAssertEqual(start, before)
        }
        XCTAssertEqual(AidenMachineTrace.take(from: Machine.self).count, 5)
    }

    func testAFolderIsReadAPageAtATime() {
        var tree = AidenWorkspaceTreeMachine()
        _ = tree.handle(.load)
        _ = tree.handle(.readLive(1, index("root", ["src"])))
        guard case .readPage(let first, cursor: nil)? = tree.handle(.loadPage(folder: "src")).first else { return XCTFail("No page asked") }
        XCTAssertEqual(tree.handle(.loadPage(folder: "src")), [], "The same page was asked for twice")
        XCTAssertEqual(tree.state.folders["src"]?.isLoaded, false)
        _ = tree.handle(.pageRead(first, folder: "src", index("one", ["src/a", "src"], cursor: "c2")))
        XCTAssertEqual(tree.index?.entries.map(\.displayPath), ["src", "src/a"])
        XCTAssertEqual(tree.state.folders["src"], .partial(cursor: "c2"))

        guard case .readPage(let second, cursor: "c2")? = tree.handle(.loadPage(folder: "src")).first else { return XCTFail("No second page") }
        XCTAssertEqual(tree.state.folders["src"]?.isLoaded, true, "What was read is still there")
        XCTAssertEqual(tree.handle(.pageFailed(second, folder: "src")), [], "Failing to read more closed the folder")
        XCTAssertEqual(tree.state.folders["src"], .partial(cursor: "c2"))

        guard case .readPage(let third, _)? = tree.handle(.loadPage(folder: "src")).first else { return XCTFail("No retry") }
        _ = tree.handle(.pageRead(third, folder: "src", index("two", ["src/b"])))
        XCTAssertEqual(tree.state.folders["src"], .complete)
        XCTAssertEqual(tree.handle(.loadPage(folder: "src")), [])

        guard case .readPage(let fourth, _)? = tree.handle(.loadPage(folder: "src/a")).first else { return XCTFail("No other folder") }
        XCTAssertEqual(tree.handle(.pageFailed(fourth, folder: "src/a")), [.closeFolder("src/a")])
        XCTAssertNil(tree.state.folders["src/a"])

        guard case .readPage(let fifth, _)? = tree.handle(.loadPage(folder: "src/a")).first else { return XCTFail("No page asked") }
        let many = index("many", (0..<4_000).map { "src/a/\($0)" })
        XCTAssertEqual(tree.handle(.pageRead(fifth, folder: "src/a", many)), [.sayTreeIsFull])
        XCTAssertEqual(tree.index?.entries.count, 3)
        XCTAssertNil(tree.state.folders["src/a"])
    }

    // MARK: Git review

    private func review(_ branch: String) -> AidenGitReview {
        AidenGitReview(kind: "review", branch: branch, uncommitted: 0, files: [])
    }

    func testTheReviewMovesEachStateOneWay() {
        typealias Machine = AidenGitReviewMachine
        func machine(_ events: Machine.Event...) -> Machine {
            var machine = Machine()
            for event in events { _ = machine.handle(event) }
            return machine
        }
        let main = review("main"), topic = review("topic"), may = AidenGitCapability(allowed: true, reason: nil)
        let answered = Machine.Event.answered(1, main, snapshotId: "s1", may)
        let unread = machine()
        let saved = machine(.foundSaved(main))
        let live = machine(.refresh, answered)
        let failed = machine(.refresh, .failed(1, "No."))
        let liveFailed = machine(.refresh, answered, .refresh, .failed(2, "No."))
        let reading = machine(.refresh)
        let rereading = machine(.refresh, answered, .refresh)

        XCTAssertNil(saved.snapshotId, "A saved review can't be committed")
        XCTAssertEqual(live.snapshotId, "s1")
        XCTAssertEqual(failed.failure, "No.")
        XCTAssertEqual(liveFailed.review, main)
        XCTAssertEqual(liveFailed.failure, "No.")
        XCTAssertEqual(rereading.review, main)

        for var start in [unread, saved, live, failed, liveFailed] {
            XCTAssertEqual(start.handle(.refresh).count, 1)
            XCTAssertTrue(start.isReading)
            XCTAssertNil(start.failure, "An old failure shows while the next read is out")
        }
        for var start in [reading, rereading] {
            XCTAssertEqual(start.handle(.refresh), [])
            XCTAssertEqual(start.handle(.reread).count, 1, "A read from before the change was trusted")
        }

        for var start in [unread, saved, live, failed, liveFailed, reading, rereading] {
            let before = start
            XCTAssertEqual(start.handle(.answered(99, topic, snapshotId: "s9", may)), [])
            XCTAssertEqual(start.handle(.failed(99, "Late.")), [])
            XCTAssertEqual(start.handle(.cancelled(99)), [])
            XCTAssertEqual(start, before)
        }

        var cancelled = rereading
        _ = cancelled.handle(.cancelled(2))
        XCTAssertEqual(cancelled.state, live.state)
        var overLive = live
        _ = overLive.handle(.foundSaved(topic))
        XCTAssertEqual(overLive.review, main, "A saved review covered the Mac's own")

        // Away, a saved review stands. Refused, it goes.
        var away = saved
        _ = away.handle(.unreachable("Away."))
        XCTAssertEqual(away.review, main)
        XCTAssertEqual(away.failure, "Away.")
        _ = away.handle(.refresh)
        XCTAssertEqual(away.handle(.failed(1, "Gone.")), [.forgetSaved])
        XCTAssertNil(away.review)
        XCTAssertEqual(away.failure, "Gone.")
        var nothing = unread
        _ = nothing.handle(.unreachable("Away."))
        XCTAssertEqual(nothing.failure, "Away.")
    }

    // MARK: Git changes

    func testAGitChangeMovesEachStateOneWay() {
        typealias Machine = AidenGitMutationMachine
        let commit = AidenGitChange.Request.commit(snapshot: "s", message: "m", stagedOnly: false)
        let push = AidenGitChange.Request.push(snapshot: "p", remote: "origin", branch: "main")
        let first = UUID(), second = UUID()
        func machine(_ events: Machine.Event...) -> Machine {
            var machine = Machine()
            for event in events { _ = machine.handle(event) }
            return machine
        }
        let sent = AidenGitChange(key: first, request: commit)
        let idle = machine()
        let running = machine(.make(commit, key: first))
        let unsettled = machine(.make(commit, key: first), .ended(key: first, .unknown))
        XCTAssertEqual(running.state, .running(sent))
        XCTAssertEqual(unsettled.state, .unsettled(sent))
        XCTAssertEqual([idle, running, unsettled].map(\.isRunning), [false, true, false])

        var made = running
        _ = made.handle(.ended(key: first, .made))
        XCTAssertEqual(made.state, .idle)
        var refused = running
        _ = refused.handle(.ended(key: first, .refused))
        XCTAssertEqual(refused.state, .idle)

        var same = unsettled
        XCTAssertEqual(same.handle(.make(commit, key: second)), [.send(sent)], "The same commit went out as a second one")
        var other = unsettled
        XCTAssertEqual(other.handle(.make(push, key: second)), [.send(AidenGitChange(key: second, request: push))])
        var retried = unsettled
        XCTAssertEqual(retried.handle(.retry), [.send(sent)])

        for var start in [idle, running, unsettled] {
            let before = start
            XCTAssertEqual(start.handle(.ended(key: second, .made)), [])
            XCTAssertEqual(start, before)
        }
        _ = AidenMachineTrace.take(from: Machine.self)
        var busy = running
        XCTAssertEqual(busy.handle(.make(push, key: second)), [])
        XCTAssertEqual(busy.handle(.retry), [])
        var still = idle
        XCTAssertEqual(still.handle(.retry), [])
        XCTAssertEqual(AidenMachineTrace.take(from: Machine.self).map(\.state), ["running", "running", "idle"])
    }

    func testAPushIsConfirmedOnceOnTheNewestAnswer() {
        typealias Machine = AidenGitPushMachine
        let allowed = AidenGitPushCapability(kind: "push-capability", allowed: true, reason: nil, remote: "origin", branch: "main")
        let refused = AidenGitPushCapability(kind: "push-capability", allowed: false, reason: "Nothing to push.", remote: nil, branch: nil)
        func machine(_ events: Machine.Event...) -> Machine {
            var machine = Machine()
            for event in events { _ = machine.handle(event) }
            return machine
        }
        let idle = machine(), asking = machine(.prepare), ready = machine(.prepare, .answered(1, allowed, snapshotId: "s"))
        XCTAssertEqual(ready.ready, allowed)

        for var start in [idle, asking, ready] {
            guard case .ask? = start.handle(.prepare).first else { return XCTFail("Not asked") }
            XCTAssertNil(start.ready, "An earlier answer can still be confirmed")
        }
        var no = asking
        XCTAssertEqual(no.handle(.answered(1, refused, snapshotId: nil)), [.sayWhyNot("Nothing to push.")])
        XCTAssertEqual(no.state, .idle)
        var failed = asking
        _ = failed.handle(.failed(1))
        XCTAssertEqual(failed.state, .idle)
        var confirmed = ready
        XCTAssertEqual(confirmed.handle(.confirm), [.push(snapshot: "s", remote: "origin", branch: "main")])
        XCTAssertEqual(confirmed.state, .idle)
        var dismissed = ready
        _ = dismissed.handle(.dismiss)
        XCTAssertEqual(dismissed.state, .idle)

        for var start in [idle, asking, ready] {
            let before = start
            XCTAssertEqual(start.handle(.answered(99, allowed, snapshotId: "old")), [])
            XCTAssertEqual(start.handle(.failed(99)), [])
            XCTAssertEqual(start, before)
        }
        _ = AidenMachineTrace.take(from: Machine.self)
        for var start in [idle, asking] {
            XCTAssertEqual(start.handle(.confirm), [])
            XCTAssertEqual(start.handle(.dismiss), [])
        }
        XCTAssertEqual(AidenMachineTrace.take(from: Machine.self).map(\.event), ["confirm", "confirm"])
    }

    // MARK: Folders on the computer

    private func page(_ names: [String], cursor: String? = nil) -> AidenBrowserPage {
        AidenBrowserPage(
            rootId: "root", label: "Projects", breadcrumbs: [],
            entries: names.map { AidenBrowserEntry(id: "id-\($0)", name: $0, location: "loc-\($0)") }, nextCursor: cursor
        )
    }

    func testAFolderPageMovesEachStateOneWay() {
        typealias Machine = AidenFolderPageMachine
        func machine(_ events: Machine.Event...) -> Machine {
            var machine = Machine()
            for event in events { _ = machine.handle(event) }
            return machine
        }
        let one = page(["a"], cursor: "c"), two = page(["b"])
        let unread = machine(), reading = machine(.load), failed = machine(.load, .failed(1, "No."))
        let shown = machine(.load, .answered(1, one)), more = machine(.load, .answered(1, one), .loadMore)
        let moreFailed = machine(.load, .answered(1, one), .loadMore, .failed(2, "No."))

        for var start in [unread, reading, failed] { XCTAssertEqual(start.handle(.load).count, 1) }
        for var start in [shown, more, moreFailed] { XCTAssertEqual(start.handle(.load), [], "Coming back read the folder again") }
        for var start in [shown, moreFailed] {
            guard case .read(_, cursor: "c")? = start.handle(.loadMore).first else { return XCTFail("No next page") }
        }
        XCTAssertEqual(moreFailed.state, .shown(one, more: .failed("No.")), "Failing to read more lost what was read")
        var joined = more
        _ = joined.handle(.answered(2, two))
        XCTAssertEqual(joined.state, .shown(page(["a", "b"]), more: .idle))
        XCTAssertEqual(joined.handle(.loadMore), [], "There is no next page")
        var cancelled = more
        _ = cancelled.handle(.cancelled(2))
        XCTAssertEqual(cancelled.state, shown.state)
        var cancelledFirst = reading
        _ = cancelledFirst.handle(.cancelled(1))
        XCTAssertEqual(cancelledFirst.state, .unread)

        for var start in [unread, reading, failed, shown, more, moreFailed] {
            let before = start
            XCTAssertEqual(start.handle(.answered(99, two)), [])
            XCTAssertEqual(start.handle(.failed(99, "Late.")), [])
            XCTAssertEqual(start.handle(.cancelled(99)), [])
            XCTAssertEqual(start, before)
        }
        _ = AidenMachineTrace.take(from: Machine.self)
        for var start in [unread, reading, failed] { XCTAssertEqual(start.handle(.loadMore), []) }
        XCTAssertEqual(AidenMachineTrace.take(from: Machine.self).count, 3)
    }

    // MARK: A page Aiden saved

    func testAPageMovesEachStateOneWay() {
        typealias Machine = AidenVisualPageMachine
        func machine(_ events: Machine.Event...) -> Machine {
            var machine = Machine()
            for event in events { machine.handle(event) }
            return machine
        }
        let loading = machine(.load)
        let drawing = machine(.load, .loaded(1, .live("<p>"))), shown = machine(.load, .loaded(1, .live("<p>")), .drawn(1))
        let old = machine(.load, .loaded(1, .cached("<p>"))), failed = machine(.load, .loaded(1, .failed("No.")))
        XCTAssertEqual(drawing.state, .document(1, html: "<p>", outdated: false, isDrawn: false))
        XCTAssertEqual(shown.state, .document(1, html: "<p>", outdated: false, isDrawn: true))
        XCTAssertEqual(old.state, .document(1, html: "<p>", outdated: true, isDrawn: false))
        XCTAssertEqual(failed.state, .failed("No."))

        for var start in [loading, drawing, shown, old, failed] {
            XCTAssertEqual(start.handle(.load), 2)
            XCTAssertEqual(start.state, .loading(2))
            // The page before says something after a new one was asked for.
            start.handle(.drawn(1))
            start.handle(.stopped(1, "Late."))
            start.handle(.loaded(1, .live("old")))
            XCTAssertEqual(start.state, .loading(2))
        }
        for var start in [drawing, shown, old] {
            start.handle(.stopped(1, "Stopped."))
            XCTAssertEqual(start.state, .failed("Stopped."))
            start.handle(.drawn(1))
            XCTAssertEqual(start.state, .failed("Stopped."), "A page that was given up on came back")
        }
    }

    // MARK: What the list asks

    func testARefusedNameIsKeptForItsOwnWorkspaceOnly() {
        typealias Machine = AidenWorkspacePromptMachine
        let a = workspace("a"), b = workspace("b")
        var prompt = Machine()
        prompt.handle(.ask(.name, a))
        XCTAssertTrue(prompt.isAsking(.name))
        XCTAssertFalse(prompt.isAsking(.removal))
        XCTAssertEqual(prompt.startingName(for: a), "Name a")
        prompt.handle(.closed)
        prompt.handle(.sentName("New a", workspaceId: "a"))
        XCTAssertEqual(prompt.state, .none)
        XCTAssertEqual(prompt.startingName(for: a), "New a")
        XCTAssertEqual(prompt.startingName(for: b), "Name b")

        // b's name is sent and refused while a's is still on its way.
        prompt.handle(.sentName("New b", workspaceId: "b"))
        prompt.handle(.forgetName(workspaceId: "a"))
        XCTAssertEqual(prompt.startingName(for: b), "New b", "a's success dropped the name b was refused")
        prompt.handle(.forgetName(workspaceId: "b"))
        XCTAssertEqual(prompt.startingName(for: b), "Name b")

        for question in [Machine.Question.name, .firstArchive, .removal] {
            prompt.handle(.ask(question, a))
            XCTAssertEqual(prompt.workspace, a)
            prompt.handle(.ask(.removal, b))
            XCTAssertEqual(prompt.state, .asking(.removal, b), "Two questions at once")
            prompt.handle(.closed)
            XCTAssertNil(prompt.workspace)
        }
    }
}
