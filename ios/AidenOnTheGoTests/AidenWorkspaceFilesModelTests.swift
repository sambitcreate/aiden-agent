import XCTest
@testable import AidenOnTheGo

/// A workspace's files against a demo Mac: the open file and what's typed in
/// it, the tree, and a folder's pages.
@MainActor
final class AidenWorkspaceFilesModelTests: XCTestCase {
    private static let host = "laptop"
    private static let root = "/workspaces/ws-1/files"
    private let notesId = "file_\(String(repeating: "n", count: 43))"
    private let readmeId = "file_\(String(repeating: "r", count: 43))"
    private let rotatedId = "file_\(String(repeating: "s", count: 43))"
    private let folderId = "file_\(String(repeating: "d", count: 43))"

    private struct Mac {
        let responder: AidenDemoResponder
        let coordinator: AidenRemoteCoordinator
        let cache: AidenWorkspaceEnvironmentCache
        let model: AidenWorkspaceFilesModel
        let scheduler: AidenHostConnectScheduler

        @MainActor func count(_ request: String) -> Int {
            responder.requests(instanceId: AidenWorkspaceFilesModelTests.host).filter { $0 == request }.count
        }
    }

    private func mac() async throws -> Mac {
        let directory = FileManager.default.temporaryDirectory
            .appending(path: "AidenFiles-\(UUID().uuidString)", directoryHint: .isDirectory)
        addTeardownBlock { try? FileManager.default.removeItem(at: directory) }
        let cache = AidenWorkspaceEnvironmentCache(directory: directory)
        let responder = AidenDemoResponder()
        let coordinator = AidenDemoHosts.coordinator(
            installations: [AidenDemoHosts.installation(instanceId: Self.host, name: "Laptop")],
            responder: responder,
            workspaceEnvironmentCache: cache,
            machinePreferences: AidenMachinePreferencesStore(defaults: AidenDemoHosts.isolatedDefaults())
        )
        let scheduler = AidenHostConnectScheduler(
            registry: coordinator.hosts, pathChanges: AsyncStream { _ in }, maxConcurrentConnects: 2, probeTimeout: 30
        )
        await coordinator.start()
        await scheduler.foregrounded()
        try await waitUntil("the Mac connects") { coordinator.hosts.connection(for: Self.host)?.connectionState == .connected }
        reply(responder, Self.root, query: "tree=1", tree(snapshot: "root-1"))
        reply(responder, "\(Self.root)/\(notesId)", file(notesId, "Notes.md", "notes\n", version: "1"))
        reply(responder, "\(Self.root)/\(readmeId)", file(readmeId, "README.md", "readme\n", version: "2"))
        let workspace = AidenWorkspace(
            id: "ws-1", name: "Workspace", permission: .ask, hasFolder: true, isManagedWorktree: false,
            branchName: nil, repositoryName: nil, git: nil, createdAt: .now, updatedAt: .now, revision: "r1"
        )
        let model = AidenWorkspaceFilesModel(
            workspace: workspace, owner: try coordinator.ownerContext(for: Self.host), cache: cache
        )
        return Mac(responder: responder, coordinator: coordinator, cache: cache, model: model, scheduler: scheduler)
    }

    private func reply(_ responder: AidenDemoResponder, method: String = "GET", _ path: String, query: String? = nil, status: Int = 200, _ json: String) {
        responder.reply(instanceId: Self.host, method: method, path: path, query: query, status: status, json: Data(json.utf8))
    }

    private func tree(snapshot: String) -> String {
        """
        {"snapshotId":"\(snapshot)","entries":[
          {"id":"\(folderId)","displayPath":"src","name":"src","kind":"directory"},
          {"id":"\(notesId)","displayPath":"Notes.md","name":"Notes.md","kind":"file"},
          {"id":"\(readmeId)","displayPath":"README.md","name":"README.md","kind":"file"}
        ],"truncated":false,"maxEntries":4000,"maxDepth":20,"directoryPath":""}
        """
    }

    private func file(_ id: String, _ path: String, _ content: String, version: Character) -> String {
        let text = content.replacingOccurrences(of: "\n", with: "\\n")
        return """
        {"id":"\(id)","displayPath":"\(path)","content":"\(text)","version":"\(String(repeating: version, count: 64))","truncated":false}
        """
    }

    private func failure(_ code: String) -> String {
        #"{"error":{"code":"\#(code)","message":"No.","requestId":"r","retryable":false}}"#
    }

    private func entry(_ path: String, in model: AidenWorkspaceFilesModel) throws -> AidenWorkspaceFileEntry {
        try XCTUnwrap(model.index?.entries.first { $0.displayPath == path })
    }

    private func waitUntil(_ what: String, _ condition: () -> Bool) async throws {
        let deadline = ContinuousClock.now + .seconds(10)
        while !condition() {
            guard ContinuousClock.now < deadline else { return XCTFail("Timed out: \(what)") }
            try await Task.sleep(for: .milliseconds(5))
        }
    }

    // MARK: The open file

    func testASaveKeepsTheFileOpenAndFollowsItsNewHandle() async throws {
        let mac = try await mac()
        await mac.model.load(coordinator: mac.coordinator)
        let opened = await mac.model.open(try entry("Notes.md", in: mac.model), coordinator: mac.coordinator)
        XCTAssertTrue(opened)
        XCTAssertEqual(mac.model.draft, "notes\n")
        XCTAssertTrue(mac.model.canEditDocument)

        mac.model.draft = "edited\n"
        reply(mac.responder, method: "PUT", "\(Self.root)/\(notesId)", file(rotatedId, "Notes.md", "edited\n", version: "3"))
        let saved = await mac.model.save(coordinator: mac.coordinator)

        XCTAssertTrue(saved)
        XCTAssertEqual(mac.model.document?.id, rotatedId)
        XCTAssertEqual(mac.model.document?.content, mac.model.draft)
        XCTAssertEqual(try entry("Notes.md", in: mac.model).id, rotatedId, "The tree still opens the old handle")
        XCTAssertFalse(mac.model.isSaving)
    }

    func testARefusedSaveKeepsWhatWasTyped() async throws {
        let mac = try await mac()
        await mac.model.load(coordinator: mac.coordinator)
        _ = await mac.model.open(try entry("Notes.md", in: mac.model), coordinator: mac.coordinator)
        mac.model.draft = "edited\n"
        reply(mac.responder, method: "PUT", "\(Self.root)/\(notesId)", status: 409, failure("revision_conflict"))

        let saved = await mac.model.save(coordinator: mac.coordinator)

        XCTAssertFalse(saved)
        XCTAssertEqual(mac.model.draft, "edited\n")
        XCTAssertEqual(mac.model.document?.content, "notes\n")
        XCTAssertEqual(mac.model.errorMessage?.contains("changed on the paired computer"), true)
    }

    func testASavedCopyIsReadOnlyUntilTheLiveFileArrives() async throws {
        let mac = try await mac()
        await mac.model.load(coordinator: mac.coordinator)
        let notes = try entry("Notes.md", in: mac.model)
        _ = await mac.model.open(notes, coordinator: mac.coordinator)
        reply(mac.responder, "\(Self.root)/\(notesId)", file(notesId, "Notes.md", "newer\n", version: "4"))
        let release = mac.responder.hold(instanceId: Self.host, path: "\(Self.root)/\(notesId)")
        let reopening = Task { await mac.model.open(notes, coordinator: mac.coordinator) }
        try await waitUntil("the saved copy shows") { !mac.model.canEditDocument }
        XCTAssertEqual(mac.model.draft, "notes\n")

        release()
        let opened = await reopening.value
        XCTAssertTrue(opened)
        XCTAssertTrue(mac.model.canEditDocument)
        XCTAssertEqual(mac.model.draft, "newer\n")
    }

    /// Save, leave, open another file: the first file's answer is late.
    func testALateSaveAnswerLeavesTheFileOpenedSinceAlone() async throws {
        let mac = try await mac()
        await mac.model.load(coordinator: mac.coordinator)
        _ = await mac.model.open(try entry("Notes.md", in: mac.model), coordinator: mac.coordinator)
        mac.model.draft = "edited\n"
        reply(mac.responder, method: "PUT", "\(Self.root)/\(notesId)", file(rotatedId, "Notes.md", "edited\n", version: "3"))
        let release = mac.responder.hold(instanceId: Self.host, path: "\(Self.root)/\(notesId)")
        let saving = Task { await mac.model.save(coordinator: mac.coordinator) }
        try await waitUntil("the save goes out") { mac.count("PUT \(Self.root)/\(self.notesId)") == 1 }

        _ = await mac.model.open(try entry("README.md", in: mac.model), coordinator: mac.coordinator)
        mac.model.draft = "typed in the readme\n"
        release()
        _ = await saving.value

        XCTAssertEqual(mac.model.document?.displayPath, "README.md", "The saved file took the open one's place")
        XCTAssertEqual(mac.model.draft, "typed in the readme\n")
        XCTAssertEqual(try entry("Notes.md", in: mac.model).id, rotatedId)
    }

    func testWordsTypedWhileAFileSavesAreKept() async throws {
        let mac = try await mac()
        await mac.model.load(coordinator: mac.coordinator)
        _ = await mac.model.open(try entry("Notes.md", in: mac.model), coordinator: mac.coordinator)
        mac.model.draft = "edited\n"
        reply(mac.responder, method: "PUT", "\(Self.root)/\(notesId)", file(notesId, "Notes.md", "edited\n", version: "3"))
        let release = mac.responder.hold(instanceId: Self.host, path: "\(Self.root)/\(notesId)")
        let saving = Task { await mac.model.save(coordinator: mac.coordinator) }
        try await waitUntil("the save goes out") { mac.count("PUT \(Self.root)/\(self.notesId)") == 1 }

        mac.model.draft = "edited\nand more\n"
        release()
        let saved = await saving.value

        XCTAssertTrue(saved)
        XCTAssertEqual(mac.model.draft, "edited\nand more\n", "Typing during the save was lost")
        XCTAssertEqual(mac.model.document?.content, "edited\n")
    }

    /// "Reload from computer" trades the typed words for the Mac's. Without
    /// the Mac's there is nothing to trade them for.
    func testAReloadThatFailsKeepsWhatWasTyped() async throws {
        let mac = try await mac()
        await mac.model.load(coordinator: mac.coordinator)
        _ = await mac.model.open(try entry("Notes.md", in: mac.model), coordinator: mac.coordinator)
        mac.model.draft = "edited\n"
        reply(mac.responder, "\(Self.root)/\(notesId)", status: 500, failure("internal_error"))

        await mac.model.reloadDocument(coordinator: mac.coordinator)

        XCTAssertEqual(mac.model.draft, "edited\n")
        XCTAssertNotNil(mac.model.errorMessage)
        XCTAssertTrue(mac.model.canEditDocument)
    }

    /// A file's handle lasts ten minutes. Words typed for longer still save.
    func testAFileOpenTooLongForItsHandleStillSaves() async throws {
        let mac = try await mac()
        await mac.model.load(coordinator: mac.coordinator)
        _ = await mac.model.open(try entry("Notes.md", in: mac.model), coordinator: mac.coordinator)
        mac.model.draft = "edited\n"
        reply(mac.responder, method: "PUT", "\(Self.root)/\(notesId)", status: 410, failure("handle_expired"))
        reply(mac.responder, "\(Self.root)/by-path", file(rotatedId, "Notes.md", "notes\n", version: "1"))
        reply(mac.responder, method: "PUT", "\(Self.root)/\(rotatedId)", file(rotatedId, "Notes.md", "edited\n", version: "3"))

        let saved = await mac.model.save(coordinator: mac.coordinator)

        XCTAssertTrue(saved)
        XCTAssertNil(mac.model.errorMessage)
        XCTAssertEqual(mac.model.document?.content, "edited\n")
        XCTAssertEqual(try entry("Notes.md", in: mac.model).id, rotatedId)
    }

    /// An editor on the Mac often saves by putting a new file in the old one's
    /// place, which ends the handle rather than reading as a newer version.
    func testAFileReplacedOnTheComputerIsNotWrittenOver() async throws {
        let mac = try await mac()
        await mac.model.load(coordinator: mac.coordinator)
        _ = await mac.model.open(try entry("Notes.md", in: mac.model), coordinator: mac.coordinator)
        mac.model.draft = "edited\n"
        reply(mac.responder, method: "PUT", "\(Self.root)/\(notesId)", status: 409, failure("filesystem_identity_changed"))
        reply(mac.responder, "\(Self.root)/by-path", file(rotatedId, "Notes.md", "theirs\n", version: "9"))

        let saved = await mac.model.save(coordinator: mac.coordinator)

        XCTAssertFalse(saved)
        XCTAssertTrue(mac.model.isConflicted, "There is no way to get the computer's version")
        XCTAssertEqual(mac.model.draft, "edited\n")
        XCTAssertEqual(mac.count("PUT \(Self.root)/\(rotatedId)"), 0)

        await mac.model.reloadDocument(coordinator: mac.coordinator)

        XCTAssertEqual(mac.model.draft, "theirs\n")
        XCTAssertFalse(mac.model.isConflicted)
        XCTAssertNil(mac.model.errorMessage)
    }

    /// Even when a handle expires after ten minutes, a file edited on the Mac
    /// meanwhile must conflict rather than overwrite the Mac's version.
    func testAnExpiredHandleWhoseFileChangedOnTheComputerIsNotWrittenOver() async throws {
        let mac = try await mac()
        await mac.model.load(coordinator: mac.coordinator)
        _ = await mac.model.open(try entry("Notes.md", in: mac.model), coordinator: mac.coordinator)
        mac.model.draft = "edited\n"
        reply(mac.responder, method: "PUT", "\(Self.root)/\(notesId)", status: 410, failure("handle_expired"))
        reply(mac.responder, "\(Self.root)/by-path", file(rotatedId, "Notes.md", "theirs\n", version: "9"))

        let saved = await mac.model.save(coordinator: mac.coordinator)

        XCTAssertFalse(saved)
        XCTAssertTrue(mac.model.isConflicted)
        XCTAssertEqual(mac.model.draft, "edited\n")
        XCTAssertEqual(mac.count("PUT \(Self.root)/\(rotatedId)"), 0)
    }

    /// Valid filenames containing `:`, `?`, or `#` still reload and recover
    /// expired handles directly by path instead of failing markdown-link checks.
    func testReloadAndStaleHandleSaveWorkForFilenamesWithSpecialPunctuation() async throws {
        let mac = try await mac()
        let specialName = "2026-01-01:notes#1?.md"
        let specialId = "file_\(String(repeating: "p", count: 43))"
        let specialRotatedId = "file_\(String(repeating: "q", count: 43))"
        reply(mac.responder, Self.root, query: "tree=1", """
        {"snapshotId":"root-special","entries":[
          {"id":"\(specialId)","displayPath":"\(specialName)","name":"\(specialName)","kind":"file"}
        ],"truncated":false,"maxEntries":4000,"maxDepth":20,"directoryPath":""}
        """)
        reply(mac.responder, "\(Self.root)/\(specialId)", file(specialId, specialName, "original\n", version: "1"))
        await mac.model.load(coordinator: mac.coordinator)
        let opened = await mac.model.open(try entry(specialName, in: mac.model), coordinator: mac.coordinator)
        XCTAssertTrue(opened)

        mac.model.draft = "edited\n"
        reply(mac.responder, method: "PUT", "\(Self.root)/\(specialId)", status: 410, failure("handle_expired"))
        reply(mac.responder, "\(Self.root)/by-path", file(specialRotatedId, specialName, "original\n", version: "1"))
        reply(mac.responder, method: "PUT", "\(Self.root)/\(specialRotatedId)", file(specialRotatedId, specialName, "edited\n", version: "2"))

        let saved = await mac.model.save(coordinator: mac.coordinator)
        XCTAssertTrue(saved)
        XCTAssertNil(mac.model.errorMessage)
        XCTAssertEqual(mac.model.document?.id, specialRotatedId)

        reply(mac.responder, "\(Self.root)/by-path", file(specialRotatedId, specialName, "reloaded\n", version: "3"))
        await mac.model.reloadDocument(coordinator: mac.coordinator)
        XCTAssertEqual(mac.model.draft, "reloaded\n")
        XCTAssertNil(mac.model.errorMessage)
    }

    // MARK: The tree

    func testACancelledReadLeavesTheSavedTreeMarkedAsSaved() async throws {
        let mac = try await mac()
        await mac.model.load(coordinator: mac.coordinator)
        let later = AidenWorkspaceFilesModel(
            workspace: AidenWorkspace(
                id: "ws-1", name: "Workspace", permission: .ask, hasFolder: true, isManagedWorktree: false,
                branchName: nil, repositoryName: nil, git: nil, createdAt: .now, updatedAt: .now, revision: "r1"
            ),
            owner: try mac.coordinator.ownerContext(for: Self.host), cache: mac.cache
        )
        let release = mac.responder.hold(instanceId: Self.host, path: Self.root, query: "tree=1")
        let reading = Task { await later.load(coordinator: mac.coordinator) }
        try await waitUntil("the saved tree shows") { later.index != nil }
        reading.cancel()
        await reading.value
        release()

        XCTAssertEqual(later.index?.entries.count, 3)
        XCTAssertTrue(later.isOfflineIndex, "A saved tree reads as live")
        XCTAssertFalse(later.isLoading)
    }

    func testAFolderCanBeOpenedAgainAfterARefreshFailsDuringItsPage() async throws {
        let mac = try await mac()
        await mac.model.load(coordinator: mac.coordinator)
        let folder = try entry("src", in: mac.model)
        let page = "tree=1&directory=\(folderId)"
        reply(mac.responder, Self.root, query: page, """
        {"snapshotId":"src-1","entries":[{"id":"file_\(String(repeating: "a", count: 43))","displayPath":"src/App.swift","name":"App.swift","kind":"file"}],
         "truncated":false,"maxEntries":4000,"maxDepth":20,"directoryPath":"src"}
        """)
        let release = mac.responder.hold(instanceId: Self.host, path: Self.root, query: page)
        let opening = Task { await mac.model.toggle(folder, coordinator: mac.coordinator) }
        try await waitUntil("the folder asks") { mac.model.folders["src"]?.isLoading == true }
        reply(mac.responder, Self.root, query: "tree=1", status: 500, failure("internal_error"))
        await mac.model.load(coordinator: mac.coordinator)
        release()
        await opening.value

        XCTAssertFalse(mac.model.folders["src"]?.isLoading == true, "The folder is still loading, so it can't be tapped")
    }

    func testAFolderThatFailsToOpenClosesAgain() async throws {
        let mac = try await mac()
        await mac.model.load(coordinator: mac.coordinator)
        let folder = try entry("src", in: mac.model)
        reply(mac.responder, Self.root, query: "tree=1&directory=\(folderId)", status: 500, failure("internal_error"))

        await mac.model.toggle(folder, coordinator: mac.coordinator)

        XCTAssertFalse(mac.model.expanded.contains("src"))
        XCTAssertNil(mac.model.folders["src"])
        XCTAssertNotNil(mac.model.errorMessage)
    }
}
