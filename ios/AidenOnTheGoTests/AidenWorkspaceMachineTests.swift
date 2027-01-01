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
