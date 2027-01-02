#if DEBUG
import XCTest
@testable import AidenOnTheGo

/// A Bot's files, what its chat can use and its routines, run over the demo
/// machines so every request is one the contract has.
@MainActor
final class AidenBotToolsAndRoutinesTests: XCTestCase {
    private static let botID = "bot_fixture_01"
    private static let chatID = "chat_bot_fixture_01"

    private let responder = AidenDemoResponder()
    private var coordinator: AidenRemoteCoordinator!
    private var cacheRoot: URL!
    private var cache: AidenBotCache!

    override func setUp() async throws {
        cacheRoot = FileManager.default.temporaryDirectory
            .appending(path: "AidenBotToolsAndRoutinesTests-\(UUID().uuidString)", directoryHint: .isDirectory)
        cache = AidenBotCache(root: cacheRoot)
        coordinator = AidenDemoHosts.coordinator(
            installations: [AidenDemoHosts.installation(instanceId: "studio", name: "Studio")],
            responder: responder
        )
        try answer(bot: [:])
        try answer(catalog: [:])
        responder.reply(instanceId: "studio", path: files, status: 200, json: json([
            "snapshotId": "files_1", "truncated": false, "maxEntries": 4000, "maxDepth": 20,
            "entries": [entry("notes"), entry("plan")],
        ]))
        for name in ["notes", "plan"] { answer(file: name, "The \(name)", version: 1) }
        await coordinator.start()
        try await waitUntil("the Mac to connect") { self.coordinator.connectionState == .connected }
    }

    override func tearDown() async throws {
        try? FileManager.default.removeItem(at: cacheRoot)
    }

    // MARK: Files

    func testAFileOpensWithItsWordsAndASaveSendsTheVersionItWasReadAt() async throws {
        let model = try await openedFiles()
        XCTAssertEqual(model.document?.displayPath, "notes.md")
        XCTAssertEqual(model.draft, "The notes")

        let sent = Recorder<[String: String]>()
        answerSave(of: "notes") { body in
            sent.append(["content": body["content"] as? String ?? "", "version": body["expectedVersion"] as? String ?? ""])
            return (200, self.document("notes", body["content"] as? String ?? "", version: 2))
        }
        model.draft = "The notes, longer"
        let saved = await model.save(coordinator: coordinator)

        XCTAssertTrue(saved)
        XCTAssertEqual(sent.all, [["content": "The notes, longer", "version": "version_1"]])
        XCTAssertEqual(model.document?.version, "version_2")
        XCTAssertEqual(model.draft, "The notes, longer")
        XCTAssertFalse(model.isSaving)
        XCTAssertNil(model.errorMessage)
    }

    func testASaveOverAChangedFileKeepsTheWordsAndOffersTheComputersCopy() async throws {
        let model = try await openedFiles()
        answerSave(of: "notes") { _ in
            (409, self.json(["error": [
                "code": "revision_conflict", "message": "Changed.", "requestId": "request_1", "retryable": false,
            ] as [String: Any]]))
        }
        model.draft = "Mine"
        let saved = await model.save(coordinator: coordinator)
        XCTAssertFalse(saved)
        XCTAssertEqual(model.draft, "Mine")
        XCTAssertTrue(model.offersReload)

        answer(file: "notes", "Theirs", version: 3)
        await model.reloadDocument(coordinator: coordinator)
        XCTAssertEqual(model.draft, "Theirs")
        XCTAssertFalse(model.offersReload)
        XCTAssertNil(model.errorMessage)
    }

    func testAFileThatWontOpenSaysSoAndOpensNothing() async throws {
        let model = try await openedFiles(nil)
        responder.fail(instanceId: "studio", path: "\(files)/\(fileID("plan"))", code: .timedOut)
        let opened = await model.open(entryModel("plan", in: model), coordinator: coordinator)
        XCTAssertFalse(opened)
        XCTAssertNil(model.document)
        XCTAssertNotNil(model.errorMessage)
    }

    func testTheFileTappedLastIsTheOneThatOpens() async throws {
        let model = try await openedFiles(nil)
        let release = responder.hold(instanceId: "studio", path: "\(files)/\(fileID("notes"))")
        let notes = entryModel("notes", in: model)
        let first = Task { await model.open(notes, coordinator: coordinator) }
        try await waitUntil("the first file to be asked for") { self.asked("GET \(self.files)/\(self.fileID("notes"))") == 1 }

        let second = await model.open(entryModel("plan", in: model), coordinator: coordinator)
        XCTAssertTrue(second)
        release()
        let landed = await first.value

        XCTAssertFalse(landed, "the first tap no longer opens anything")
        XCTAssertEqual(model.document?.displayPath, "plan.md")
        XCTAssertEqual(model.draft, "The plan")
    }

    func testWordsTypedWhileASaveIsOnItsWayAreKept() async throws {
        let model = try await openedFiles()
        answerSave(of: "notes") { body in (200, self.document("notes", body["content"] as? String ?? "", version: 2)) }
        let release = responder.hold(instanceId: "studio", path: "\(files)/\(fileID("notes"))")
        model.draft = "First line"
        let save = Task { await model.save(coordinator: coordinator) }
        try await waitUntil("the save to go out") { self.asked("PUT \(self.files)/\(self.fileID("notes"))") == 1 }
        model.draft = "First line, and a second"
        release()
        let saved = await save.value

        XCTAssertTrue(saved)
        XCTAssertEqual(model.document?.content, "First line")
        XCTAssertEqual(model.draft, "First line, and a second")
    }

    // MARK: What the chat can use

    func testASavedCopyShowsFirstButOnlyTheComputerOpensFiles() async throws {
        try await keep(policyRevision: "older")
        let release = responder.hold(instanceId: "studio", path: "/bots/\(Self.botID)")
        let tools = makeTools()
        let load = Task { await tools.load(coordinator: coordinator) }
        try await waitUntil("the saved copy") { tools.bot != nil }
        XCTAssertEqual(tools.bot?.access.revision, "older")
        XCTAssertNil(grant(tools))
        release()
        await load.value
        XCTAssertEqual(grant(tools)?.botPolicyRevision, "bot_policy_revision_4")
    }

    func testAFailedReadKeepsTheBotButClosesFilesAndAResetClearsBoth() async throws {
        let tools = makeTools()
        await tools.load(coordinator: coordinator)
        XCTAssertNotNil(grant(tools))
        responder.fail(instanceId: "studio", path: "/bots/\(Self.botID)", code: .timedOut)
        let refreshed = await tools.refresh(coordinator: coordinator)
        XCTAssertFalse(refreshed)
        XCTAssertNotNil(tools.bot)
        XCTAssertNotNil(tools.errorMessage)
        XCTAssertNil(grant(tools))
        tools.resetForSessionChange()
        XCTAssertNil(tools.bot)
        XCTAssertNil(tools.catalog)
        XCTAssertNil(tools.errorMessage)
    }

    func testAnotherReadNeverPutsASavedCopyOverWhatTheComputerSaid() async throws {
        let tools = makeTools()
        await tools.load(coordinator: coordinator)
        try await keep(policyRevision: "older")
        let release = responder.hold(instanceId: "studio", path: "/bots/\(Self.botID)")
        let reads = asked("GET /bots/\(Self.botID)")
        let refresh = Task { await tools.refresh(coordinator: coordinator) }
        try await waitUntil("the Bot to be read again") { self.asked("GET /bots/\(Self.botID)") == reads + 1 }
        XCTAssertEqual(grant(tools)?.botPolicyRevision, "bot_policy_revision_4")
        release()
        _ = await refresh.value
    }

    func testAReadCalledOffLeavesWhatShowedAndSaysNothing() async throws {
        let tools = makeTools()
        await tools.load(coordinator: coordinator)
        try await keep(policyRevision: "older")
        responder.fail(instanceId: "studio", path: "/bots/\(Self.botID)", code: .cancelled)
        await tools.load(coordinator: coordinator)
        XCTAssertNil(tools.errorMessage)
        XCTAssertEqual(grant(tools)?.botPolicyRevision, "bot_policy_revision_4")
    }

    // MARK: Routines

    func testASavedAndADeletedRoutineChangeTheListAtOnce() async throws {
        answerRoutines([routine("brief")])
        let model = makeRoutines()
        await model.load()
        model.apply(.saved(try decodedRoutine("review")))
        XCTAssertEqual(model.routines.map(\.id), ["brief", "review"])
        model.apply(.deleted("brief"))
        XCTAssertEqual(model.routines.map(\.id), ["review"])
        XCTAssertEqual(model.count, 1)
    }

    func testARoutineChangedOnTheComputerIsReadAgainAndSaysWhy() async throws {
        answerRoutines([routine("brief")])
        let model = makeRoutines()
        await model.load()
        answerRoutines([routine("brief", revision: 2)])
        model.apply(.stale("It changed."))
        try await waitUntil("the list to be read again") { model.routines.first?.revision == "revision_2" }
        try await waitUntil("the reason") { model.errorMessage != nil }
        XCTAssertEqual(model.errorMessage, "It changed.")
    }

    func testAListReadFromBeforeASwitchDoesNotPutItBack() async throws {
        let model = makeRoutines()
        answerRoutines([routine("brief")])
        await model.load()
        responder.reply(instanceId: "studio", method: "PATCH", path: "\(routines)/brief", status: 200) { _, _ in
            self.json(self.routine("brief", revision: 2, enabled: false))
        }
        let release = responder.hold(instanceId: "studio", path: routines)
        let older = json(["routines": [routine("brief")]])
        let newer = json(["routines": [routine("brief", revision: 2, enabled: false)]])
        let first = Flag()
        responder.reply(instanceId: "studio", path: routines, status: 200) { _ in first.setOnce() ? older : newer }
        let reads = asked("GET \(routines)")
        let load = Task { await model.load() }
        try await waitUntil("the list to be read again") { self.asked("GET \(self.routines)") == reads + 1 }

        let sending = try XCTUnwrap(model.setEnabled(try XCTUnwrap(model.routines.first), false))
        let sent = await sending.value
        XCTAssertTrue(sent)
        release()
        await load.value

        let shown = try XCTUnwrap(model.routines.first)
        XCTAssertFalse(model.isOn(shown), "the switch went back by itself")
        XCTAssertEqual(shown.revision, "revision_2")
    }

    func testAListReadFromBeforeASaveDoesNotUndoIt() async throws {
        let model = makeRoutines()
        answerRoutines([routine("brief")])
        await model.load()
        let older = json(["routines": [routine("brief")]])
        let newer = json(["routines": [routine("brief", revision: 2), routine("review")]])
        let first = Flag()
        responder.reply(instanceId: "studio", path: routines, status: 200) { _ in first.setOnce() ? older : newer }
        let release = responder.hold(instanceId: "studio", path: routines)
        let reads = asked("GET \(routines)")
        let load = Task { await model.load() }
        try await waitUntil("the list to be read again") { self.asked("GET \(self.routines)") == reads + 1 }
        model.apply(.saved(try decodedRoutine("review")))
        release()
        await load.value
        XCTAssertEqual(model.routines.map(\.id), ["brief", "review"])
    }

    func testACreateThatMayHaveArrivedGoesOutAgainOnItsKeyOnlyForTheSameWords() async throws {
        responder.reply(instanceId: "studio", method: "POST", path: routines) { _, _ in
            (status: 503, json: self.json(["error": [
                "code": "unavailable", "message": "Busy.", "requestId": "request_1", "retryable": true,
            ] as [String: Any]]))
        }
        let model = AidenBotRoutineEditorModel(
            coordinator: coordinator, machine: "studio", botID: Self.botID, routine: nil, onChange: { _ in }
        )
        var draft = AidenBotRoutineDraft()
        draft.name = "Brief"
        draft.message = "What's on today?"
        await model.save(draft)
        XCTAssertNotNil(model.message)
        await model.save(draft)
        draft.hour = 9
        await model.save(draft)

        let keys = responder.idempotencyKeys(instanceId: "studio")
        XCTAssertEqual(keys.count, 3)
        XCTAssertEqual(keys[0], keys[1], "the same words are the same routine")
        XCTAssertNotEqual(keys[1], keys[2], "changed words under the old key would be answered with the old routine")
        XCTAssertFalse(model.isDone)
    }

    func testRenamingARoutineWithAScheduleThisAppCannotReadLeavesItsScheduleAlone() throws {
        var object = routine("brief")
        object["schedule"] = NSNull()
        object["label"] = "Every 20 minutes"
        let stored = try AidenRemoteJSONDecoder.decode(AidenBotRoutine.self, from: json(object))
        var draft = AidenBotRoutineDraft(routine: stored)
        draft.name = "Short brief"

        let request = try XCTUnwrap(draft.updateRequest(comparedTo: stored))
        XCTAssertEqual(request.name, "Short brief")
        XCTAssertNil(request.schedule, "it would run every day at 8 from now on")
        XCTAssertNil(request.timezone)
    }

    func testARoutineThatMayHaveBeenMadeIsLookedFor() async throws {
        responder.reply(instanceId: "studio", method: "POST", path: routines) { _, _ in (status: 503, json: Data("{}".utf8)) }
        answerRoutines([])
        let list = makeRoutines()
        await list.load()
        let editor = AidenBotRoutineEditorModel(
            coordinator: coordinator, machine: "studio", botID: Self.botID, routine: nil, onChange: list.apply
        )
        // It was made; only the answer was lost.
        answerRoutines([routine("brief")])
        var draft = AidenBotRoutineDraft()
        draft.name = "Brief"
        draft.message = "What's on today?"
        await editor.save(draft)
        try await waitUntil("the list to be read again") { list.routines.map(\.id) == ["brief"] }
        XCTAssertNil(list.errorMessage, "the editor already said what went wrong")
    }

    func testInvalidRoutineEditShowsAnErrorInsteadOfClosingUnchanged() async throws {
        let existing = try decodedRoutine("brief")
        let editor = AidenBotRoutineEditorModel(
            coordinator: coordinator, machine: "studio", botID: Self.botID, routine: existing, onChange: { _ in }
        )
        var draft = AidenBotRoutineDraft(routine: existing)
        draft.name = "   "
        await editor.save(draft)
        XCTAssertNil(editor.ending, "An invalid edit must not silently close as unchanged")
        XCTAssertFalse(editor.isDone)
        XCTAssertNotNil(editor.message)
        editor.dismissMessage()
        XCTAssertNil(editor.message)
    }

    func testRoutineEditorIgnoresCompletionAfterPairingChanges() async throws {
        let existing = try decodedRoutine("brief")
        responder.reply(instanceId: "studio", method: "PATCH", path: "\(routines)/brief", status: 200) { _, _ in
            self.json(self.routine("brief", revision: 2))
        }
        let release = responder.hold(instanceId: "studio", path: "\(routines)/brief")
        let changes = Recorder<String>()
        let editor = AidenBotRoutineEditorModel(
            coordinator: coordinator, machine: "studio", botID: Self.botID, routine: existing
        ) { _ in changes.append("changed") }
        var draft = AidenBotRoutineDraft(routine: existing)
        draft.name = "Renamed"
        let save = Task { await editor.save(draft) }
        try await waitUntil("the update to go out") { self.asked("PATCH \(self.routines)/brief") == 1 }
        await coordinator.removeInstallation("studio")
        release()
        await save.value
        XCTAssertTrue(changes.all.isEmpty, "A stale pairing response must not mutate the list")
        XCTAssertNil(editor.ending)
        XCTAssertNil(editor.message)
    }

    func testRoutineFlipIgnoresFailureAfterPairingChanges() async throws {
        answerRoutines([routine("brief")])
        let model = makeRoutines()
        await model.load()
        responder.fail(instanceId: "studio", path: "\(routines)/brief", code: .timedOut)
        let release = responder.hold(instanceId: "studio", path: "\(routines)/brief")
        let readsBefore = asked("GET \(routines)")
        let flip = try XCTUnwrap(model.setEnabled(try XCTUnwrap(model.routines.first), false))
        try await waitUntil("the flip to go out") { self.asked("PATCH \(self.routines)/brief") == 1 }
        await coordinator.removeInstallation("studio")
        release()
        let settled = await flip.value
        XCTAssertTrue(settled, "A stale pairing failure stops quietly")
        XCTAssertNil(model.errorMessage)
        XCTAssertEqual(asked("GET \(routines)"), readsBefore)
    }

    func testRoutineSuggestionIgnoresCompletionAfterPairingChanges() async throws {
        answerRoutines([])
        let suggestionPath = "/bots/\(Self.botID)/routine-suggestions"
        responder.reply(instanceId: "studio", path: suggestionPath, status: 200, json: json([
            "suggestions": [[
                "id": "daily-checkin", "name": "Daily check-in",
                "schedule": ["kind": "daily", "time": "09:00"],
                "message": "Check what needs me today.", "label": "Every day at 9:00 AM",
            ] as [String: Any]],
        ]))
        let release = responder.hold(instanceId: "studio", path: suggestionPath)
        let model = makeRoutines()
        let load = Task { await model.load() }
        try await waitUntil("the suggestion read to go out") { self.asked("GET \(suggestionPath)") == 1 }
        await coordinator.removeInstallation("studio")
        release()
        await load.value
        XCTAssertNil(model.suggestion, "A suggestion from a removed pairing must not stick")
    }

    // MARK: Fixtures

    private final class Flag: @unchecked Sendable {
        private let lock = NSLock()
        private var isSet = false
        /// True the first time.
        func setOnce() -> Bool { lock.withLock { defer { isSet = true }; return !isSet } }
    }

    private final class Recorder<Value: Sendable>: @unchecked Sendable {
        private let lock = NSLock()
        private var values: [Value] = []
        var all: [Value] { lock.withLock { values } }
        func append(_ value: Value) { lock.withLock { values.append(value) } }
    }

    private var files: String { "/bot-conversations/\(Self.chatID)/files" }
    private var routines: String { "/bots/\(Self.botID)/routines" }

    private nonisolated func json(_ object: Any) -> Data {
        // Every value here is built from literals.
        try! JSONSerialization.data(withJSONObject: object, options: [.sortedKeys])
    }

    private func contract(_ key: String) throws -> [String: Any] {
        let url = try XCTUnwrap(Bundle(for: Self.self).url(forResource: "contract", withExtension: "json"))
        let all = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
        return try XCTUnwrap(all[key] as? [String: Any])
    }

    private func answer(bot changes: [String: Any]) throws {
        responder.reply(
            instanceId: "studio", path: "/bots/\(Self.botID)", status: 200,
            json: json(try contract("botDetail").merging(changes) { $1 })
        )
    }

    private func answer(catalog changes: [String: Any]) throws {
        responder.reply(
            instanceId: "studio", path: "/bot-capabilities", status: 200,
            json: json(try contract("botCapabilityCatalog").merging(changes) { $1 })
        )
    }

    private nonisolated func fileID(_ name: String) -> String {
        "file_\(String(repeating: name == "notes" ? "N" : "P", count: 43))"
    }

    private func entry(_ name: String) -> [String: Any] {
        ["id": fileID(name), "displayPath": "\(name).md", "name": "\(name).md", "kind": "file", "size": 9, "language": "markdown"]
    }

    private nonisolated func document(_ name: String, _ content: String, version: Int) -> Data {
        json(["id": fileID(name), "displayPath": "\(name).md", "content": content, "version": "version_\(version)", "truncated": false])
    }

    private func answer(file name: String, _ content: String, version: Int) {
        responder.reply(
            instanceId: "studio", path: "\(files)/\(fileID(name))", status: 200, json: document(name, content, version: version)
        )
    }

    private func answerSave(of name: String, _ answer: @escaping @Sendable ([String: Any]) -> (Int, Data)) {
        responder.reply(instanceId: "studio", method: "PUT", path: "\(files)/\(fileID(name))") { _, body in
            let object = body.flatMap { (try? JSONSerialization.jsonObject(with: $0)) as? [String: Any] } ?? [:]
            let (status, json) = answer(object)
            return (status: status, json: json)
        }
    }

    private func makeTools() -> AidenBotChatToolsModel {
        AidenBotChatToolsModel(chatID: Self.chatID, botID: Self.botID, machine: "studio", cache: cache)
    }

    private func grant(_ tools: AidenBotChatToolsModel) -> AidenBotConversationFileGrant? {
        tools.fileGrant(coordinator: coordinator, hostAllowsMutations: true)
    }

    /// Writes an older copy of the Bot where the phone keeps what it last saw.
    private func keep(policyRevision: String) async throws {
        var object = try contract("botDetail")
        var access = try XCTUnwrap(object["access"] as? [String: Any])
        access["revision"] = policyRevision
        object["access"] = access
        let bot = try AidenRemoteJSONDecoder.decode(AidenBotDetail.self, from: json(object))
        let installation = try XCTUnwrap(coordinator.botInstallation(on: "studio"))
        _ = try await cache.mergeAndStore(
            AidenBotCacheSegments(details: [bot]),
            instanceId: installation.id,
            deviceId: installation.deviceId
        )
    }

    func testTheLastRunIsSaidInAFewWords() throws {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = .gmt
        calendar.locale = Locale(identifier: "en_US")
        let now = Date(timeIntervalSince1970: 1_796_122_800) // 1 December 2026, 11:00
        func words(_ result: String?, at ranAt: String? = "2026-12-01T08:00:00.000Z") throws -> AidenRowStatus? {
            var value = routine("brief")
            value["lastResult"] = result
            value["lastRunAt"] = ranAt
            return try AidenRemoteJSONDecoder.decode(AidenBotRoutine.self, from: json(value)).lastRun(now: now, calendar: calendar)
        }
        XCTAssertNil(try words(nil, at: nil), "It hasn't run yet")
        XCTAssertEqual(try words("success"), AidenRowStatus("done today", tone: .neutral))
        XCTAssertEqual(try words("success", at: "2026-11-30T23:00:00.000Z")?.text, "done yesterday")
        XCTAssertEqual(try words("success", at: "2026-11-03T08:00:00.000Z")?.text, "done Nov 3")
        XCTAssertEqual(try words("success", at: "2025-11-03T08:00:00.000Z")?.text, "done Nov 3, 2025")
        XCTAssertEqual(try words("error"), AidenRowStatus("failed today", tone: .danger))
        XCTAssertEqual(try words("blocked"), AidenRowStatus("needs you", tone: .warning))
        XCTAssertEqual(try words("silent")?.text, "ran today, nothing to report")
        XCTAssertEqual(try words("skipped")?.text, "skipped today")
        XCTAssertEqual(try words("success")?.asValue.text, "Done today")
    }

    /// The Files sheet's model with its list read, and one file open unless `name` is nil.
    private func openedFiles(_ name: String? = "notes") async throws -> AidenBotConversationFilesModel {
        let tools = makeTools()
        await tools.load(coordinator: coordinator)
        let model = AidenBotConversationFilesModel(grant: try XCTUnwrap(grant(tools)))
        await model.load(coordinator: coordinator)
        XCTAssertEqual(model.index?.entries.count, 2)
        if let name {
            let opened = await model.open(entryModel(name, in: model), coordinator: coordinator)
            XCTAssertTrue(opened)
        }
        return model
    }

    private func entryModel(_ name: String, in model: AidenBotConversationFilesModel) -> AidenWorkspaceFileEntry {
        // The list was read above.
        model.index!.entries.first { $0.id == fileID(name) }!
    }

    private nonisolated func routine(_ id: String, revision: Int = 1, enabled: Bool = true) -> [String: Any] {
        [
            "id": id, "botId": Self.botID, "name": id.capitalized, "message": "What's on today?",
            "schedule": ["kind": "daily", "time": "08:00"], "timezone": "UTC", "label": "Every day at 8:00 AM",
            "enabled": enabled, "updatedAt": "2026-12-01T08:00:00.000Z", "revision": "revision_\(revision)",
        ]
    }

    private func decodedRoutine(_ id: String) throws -> AidenBotRoutine {
        try AidenRemoteJSONDecoder.decode(AidenBotRoutine.self, from: json(routine(id)))
    }

    private func answerRoutines(_ list: [[String: Any]]) {
        responder.reply(instanceId: "studio", path: routines, status: 200, json: json(["routines": list]))
    }

    private func makeRoutines() -> AidenBotRoutinesModel {
        AidenBotRoutinesModel(coordinator: coordinator, machine: "studio", botID: Self.botID)
    }

    private func asked(_ request: String) -> Int {
        responder.requests(instanceId: "studio").filter { $0 == request }.count
    }

    private func waitUntil(_ what: String, _ condition: () -> Bool) async throws {
        let deadline = Date().addingTimeInterval(10)
        while !condition() {
            guard Date() < deadline else { return XCTFail("Waited too long for \(what)") }
            try await Task.sleep(for: .milliseconds(10))
        }
    }
}
#endif
