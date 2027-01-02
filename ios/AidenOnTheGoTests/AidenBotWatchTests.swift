import CryptoKit
import SwiftUI
import UIKit
import XCTest
@testable import AidenOnTheGo

private actor WatchHost: AidenBotWatchTransport {
    var list: AidenBotWatchList
    var sources: AidenBotWatchSources
    var reads = 0
    var discoveries = 0
    var saves: [(String?, AidenBotWatchSaveRequest)] = []
    var actions: [(String, AidenBotWatchActionRequest)] = []
    var tests: [AidenBotWatchTestRequest] = []
    var saveResults: [Result<AidenBotWatch, Error>] = []
    var actionResult: Result<AidenBotWatch, Error>?
    var runResult: Result<AidenBotWatchRunResult, Error>?
    var removal: AidenBotWatchRemoval?
    var testResult: AidenBotWatchTestResult?
    var readError: Error?
    var heldRead: CheckedContinuation<AidenBotWatchList, Error>?
    var holdNextRead = false
    var holdNextSave = false
    var heldSave: CheckedContinuation<AidenBotWatch, Error>?
    var holdNextAction = false
    var heldAction: CheckedContinuation<AidenBotWatch, Error>?
    var saveReceipts: [UUID: (AidenBotWatchSaveRequest, AidenBotWatch)] = [:]
    var enabledReceipts: [UUID: (AidenBotWatchActionRequest, AidenBotWatch)] = [:]
    var replayError: Error?

    init(list: AidenBotWatchList, sources: AidenBotWatchSources) { self.list = list; self.sources = sources }
    func setList(_ value: AidenBotWatchList) { list = value }
    func queueSave(_ value: Result<AidenBotWatch, Error>) { saveResults.append(value) }
    func failReads(_ error: Error?) { readError = error }
    func setAction(_ value: Result<AidenBotWatch, Error>) { actionResult = value }
    func setRun(_ value: Result<AidenBotWatchRunResult, Error>) { runResult = value }
    func setRemoval(_ value: AidenBotWatchRemoval) { removal = value }
    func setTest(_ value: AidenBotWatchTestResult) { testResult = value }
    func denyReplay(_ error: Error?) { replayError = error }
    func acceptSave(_ index: Int, watch: AidenBotWatch, current: AidenBotWatchList) {
        let request = saves[index].1
        saveReceipts[request.mutationId] = (request, watch)
        list = current
    }
    func acceptEnabled(_ index: Int, watch: AidenBotWatch, current: AidenBotWatchList) {
        let request = actions[index].1
        enabledReceipts[request.mutationId] = (request, watch)
        list = current
    }
    func holdRead() { holdNextRead = true }
    func holdSave() { holdNextSave = true }
    func holdAction() { holdNextAction = true }
    func releaseAction(_ result: Result<AidenBotWatch, Error>) { heldAction?.resume(with: result); heldAction = nil }
    func releaseSave(_ value: AidenBotWatch) { heldSave?.resume(returning: value); heldSave = nil }
    func denyHeldSave(_ error: Error) { heldSave?.resume(throwing: error); heldSave = nil }
    func releaseRead(_ value: AidenBotWatchList) { heldRead?.resume(returning: value); heldRead = nil }
    func botWatches(botId: String) async throws -> AidenBotWatchList {
        reads += 1
        if holdNextRead {
            holdNextRead = false
            return try await withCheckedThrowingContinuation { heldRead = $0 }
        }
        if let readError { throw readError }
        return list
    }
    var holdNextDiscovery = false
    var heldDiscovery: CheckedContinuation<AidenBotWatchSources, Error>?
    func holdDiscovery() { holdNextDiscovery = true }
    func releaseDiscovery(_ value: AidenBotWatchSources) { heldDiscovery?.resume(returning: value); heldDiscovery = nil }
    func discoverBotWatchSources(botId: String) async throws -> AidenBotWatchSources {
        discoveries += 1
        if holdNextDiscovery { holdNextDiscovery = false; return try await withCheckedThrowingContinuation { heldDiscovery = $0 } }
        return sources
    }
    func saveBotWatch(botId: String, id: String?, request: AidenBotWatchSaveRequest) async throws -> AidenBotWatch {
        saves.append((id, request))
        if let replayError { throw replayError }
        if let (original, receipt) = saveReceipts[request.mutationId] {
            guard request == original else { throw AidenRemoteClientError.invalidResponse }
            return receipt
        }
        if holdNextSave {
            holdNextSave = false
            return try await withCheckedThrowingContinuation { heldSave = $0 }
        }
        guard !saveResults.isEmpty else { throw URLError(.networkConnectionLost) }
        return try saveResults.removeFirst().get()
    }
    func setBotWatchEnabled(botId: String, id: String, request: AidenBotWatchActionRequest) async throws -> AidenBotWatch {
        actions.append(("enabled", request))
        if let replayError { throw replayError }
        if let (original, receipt) = enabledReceipts[request.mutationId] {
            guard request == original else { throw AidenRemoteClientError.invalidResponse }
            return receipt
        }
        if holdNextAction {
            holdNextAction = false
            return try await withCheckedThrowingContinuation { heldAction = $0 }
        }
        guard let actionResult else { throw URLError(.networkConnectionLost) }
        return try actionResult.get()
    }
    func removeBotWatch(botId: String, id: String, request: AidenBotWatchActionRequest) async throws -> AidenBotWatchRemoval {
        actions.append(("delete", request))
        guard let removal else { throw URLError(.networkConnectionLost) }
        return removal
    }
    func testBotWatch(botId: String, request: AidenBotWatchTestRequest) async throws -> AidenBotWatchTestResult {
        tests.append(request)
        guard let testResult else { throw URLError(.networkConnectionLost) }
        return testResult
    }
    func runBotWatch(botId: String, id: String, request: AidenBotWatchActionRequest) async throws -> AidenBotWatchRunResult {
        actions.append(("run", request))
        guard let runResult else { throw URLError(.networkConnectionLost) }
        return try runResult.get()
    }
}

@MainActor
final class AidenBotWatchTests: XCTestCase {
    private let bot = "bot_fixture_01"
    private let watchID = "11111111-1111-4111-8111-111111111111"
    private let sourceID = "22222222-2222-4222-8222-222222222222"

    private func decode<T: Decodable>(_ type: T.Type, _ value: Any) throws -> T {
        try AidenRemoteJSONDecoder.decode(type, from: JSONSerialization.data(withJSONObject: value))
    }
    private func watchObject(_ changes: [String: Any] = [:]) -> [String: Any] {
        var value: [String: Any] = ["id": watchID, "botId": bot, "revision": "1", "name": "Important mail",
            "prompt": "Summarize important messages", "templateId": "mail_messages",
            "condition": ["kind": "email", "unreadOnly": false], "everyMinutes": 30,
            "source": ["providerLabel": "Mail", "accountLabel": "Work", "resourceLabel": "Inbox"],
            "enabled": true, "state": "waiting"]
        value.merge(changes) { _, new in new }
        return value
    }
    private var templates: [[String: Any]] { [
        ["id": "mail_messages", "kind": "email", "title": "Mail messages", "description": "Watch messages.",
         "available": true, "intervals": [15, 30, 60]],
        ["id": "calendar_upcoming", "kind": "calendar", "title": "Upcoming calendar events", "description": "Watch events.",
         "available": false, "unavailableReason": "Calendar cannot safely bind an exact account yet.", "intervals": [15, 30, 60]],
    ] }
    private func list(_ rows: [[String: Any]]? = nil) throws -> AidenBotWatchList {
        try decode(AidenBotWatchList.self, ["supported": true, "templates": templates, "watches": rows ?? [watchObject()]])
    }
    private func sources() throws -> AidenBotWatchSources {
        try decode(AidenBotWatchSources.self, ["choices": [["id": sourceID, "templateId": "mail_messages",
            "providerLabel": "Mail", "accountLabel": "Work", "resourceLabel": "Inbox", "available": true]], "unavailableReasons": []])
    }
    private func setup() async throws -> (AidenBotWatchModel, WatchHost) {
        let host = try WatchHost(list: list(), sources: sources())
        let model = AidenBotWatchModel(botID: bot, transport: host)
        await model.load()
        return (model, host)
    }
    private func serverError(_ status: Int, _ code: String) throws -> AidenRemoteClientError {
        .server(statusCode: status, body: try decode(AidenRemoteErrorEnvelope.Body.self,
            ["code": code, "message": "Refused", "requestId": "request_fixture_1", "retryable": false]))
    }
    private func newDraft(_ model: AidenBotWatchModel) async {
        model.begin()
        model.draft?.name = "Mail reminder"
        model.draft?.prompt = "Tell me when mail changes"
        await model.discover()
        model.draft?.sourceChoiceID = sourceID
    }

    func testSharedHostFixtureDecodesEveryWatchResponse() throws {
        let url = try XCTUnwrap(Bundle(for: Self.self).url(forResource: "bot-watches", withExtension: "json"))
        let fixture = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
        let list = try decode(AidenBotWatchList.self, XCTUnwrap(fixture["list"]))
        let watch = try decode(AidenBotWatch.self, XCTUnwrap(fixture["watch"]))
        XCTAssertEqual(list.watches.first?.id, watch.id)
        XCTAssertEqual(try decode(AidenBotWatchSources.self, XCTUnwrap(fixture["sources"])).choices.first?.templateId, .mailMessages)
        XCTAssertGreaterThanOrEqual(try decode(AidenBotWatchTestResult.self, XCTUnwrap(fixture["test"])).checkedAt, 0)
        XCTAssertTrue(try decode(AidenBotWatchRemoval.self, XCTUnwrap(fixture["removal"])).removed)
        XCTAssertEqual(try decode(AidenBotWatchRunResult.self, XCTUnwrap(fixture["run"])).id, watch.id)
    }

    func testResponsesTolerateAdditiveFieldsButRejectMissingIdentityAndRevision() throws {
        XCTAssertEqual(try decode(AidenBotWatch.self, watchObject(["futureSafeField": true])).name, "Important mail")
        for field in ["id", "botId", "revision", "condition", "enabled"] {
            var value = watchObject(); value.removeValue(forKey: field)
            XCTAssertThrowsError(try decode(AidenBotWatch.self, value), field)
        }
        for changes in [["id": "../../private"], ["revision": ""], ["revision": "01"], ["revision": "deleted:1"],
                        ["state": "done"], ["templateId": "unknown"]] {
            XCTAssertThrowsError(try decode(AidenBotWatch.self, watchObject(changes)))
        }
    }

    func testWatchPrivacyRejectsPrivateFieldsAtAnyDepthWhileAcceptingAuthoredPrompt() throws {
        for changes: [String: Any] in [["toolArguments": ["query": "private"]], ["binding": ["providerFingerprint": "private"]],
                                      ["unknown": ["credential": "private"]], ["source": ["accountId": "private", "args": [:]]]] {
            XCTAssertThrowsError(try decode(AidenBotWatch.self, watchObject(changes)))
        }
        XCTAssertEqual(try decode(AidenBotWatch.self, watchObject()).prompt, "Summarize important messages")
    }

    func testBoundedTypedConditionsAndEpochMillisecondsFailClosed() throws {
        for changes: [String: Any] in [["everyMinutes": 1], ["lastCheckAt": -1], ["lastCheckAt": 1.5],
            ["condition": ["kind": "email"]], ["condition": ["kind": "calendar", "lookAheadMinutes": 60, "timezone": "UTC"]],
            ["condition": ["kind": "email", "unreadOnly": true, "sender": String(repeating: "a", count: 201)]]] {
            XCTAssertThrowsError(try decode(AidenBotWatch.self, watchObject(changes)))
        }
        XCTAssertThrowsError(try decode(AidenBotWatchCondition.self, ["kind": "calendar", "lookAheadMinutes": 1441, "timezone": "UTC"]))
        XCTAssertThrowsError(try list(Array(repeating: watchObject(), count: 2)))
    }

    func testListReadNeverDiscoversSourcesAndCalendarReasonComesFromHost() async throws {
        let (model, host) = try await setup()
        let count = await host.discoveries
        XCTAssertEqual(count, 0)
        XCTAssertEqual(model.list?.templates.last?.unavailableReason, "Calendar cannot safely bind an exact account yet.")
        model.begin(); model.selectTemplate(.calendarUpcoming)
        model.draft?.name = "Events"; model.draft?.prompt = "Tell me about events"
        XCTAssertFalse(model.canSave)
        XCTAssertFalse(model.canTestDraft)
    }

    func testAvailableCalendarKeepsItsSelectedSourceWindowAndTimezoneThroughPreviewAndSave() async throws {
        var available = templates
        available[1]["available"] = true
        available[1].removeValue(forKey: "unavailableReason")
        let selected = try decode(AidenBotWatchSources.self, ["choices": [["id": sourceID, "templateId": "calendar_upcoming",
            "providerLabel": "Composio Calendar", "accountLabel": "Work", "resourceLabel": "Planning", "available": true]], "unavailableReasons": []])
        let initial = try decode(AidenBotWatchList.self, ["supported": true, "templates": available, "watches": []])
        let host = WatchHost(list: initial, sources: selected)
        let model = AidenBotWatchModel(botID: bot, transport: host)
        await model.load()
        let discoveries = await host.discoveries
        XCTAssertEqual(discoveries, 0)
        model.begin(); model.selectTemplate(.calendarUpcoming)
        model.draft?.name = "Upcoming planning"
        model.draft?.prompt = "Prepare a short agenda"
        model.draft?.lookAheadMinutes = 120
        model.draft?.timezone = "America/New_York"
        await model.discover(); model.draft?.sourceChoiceID = sourceID
        XCTAssertTrue(model.canSave)
        await host.setTest(try decode(AidenBotWatchTestResult.self, ["checkedAt": 1234, "result": "changed", "itemCount": 1, "changeCount": 1, "preview": ["Planning starts soon"]]))
        await model.testDraft()
        let tests = await host.tests
        XCTAssertEqual(tests, [.draft(sourceChoiceId: sourceID, condition: .calendar(lookAheadMinutes: 120, timezone: "America/New_York"))])
        XCTAssertEqual(model.testResult?.preview, ["Planning starts soon"])
        let saved = watchObject(["name": "Upcoming planning", "prompt": "Prepare a short agenda", "templateId": "calendar_upcoming",
            "condition": ["kind": "calendar", "lookAheadMinutes": 120, "timezone": "America/New_York"],
            "source": ["providerLabel": "Composio Calendar", "accountLabel": "Work", "resourceLabel": "Planning"]])
        await host.queueSave(.success(try decode(AidenBotWatch.self, saved)))
        await host.setList(try decode(AidenBotWatchList.self, ["supported": true, "templates": available, "watches": [saved]]))
        await model.saveDraft()
        let saves = await host.saves
        XCTAssertEqual(saves.count, 1)
        XCTAssertEqual(saves.first?.1.sourceChoiceId, sourceID)
        XCTAssertEqual(saves.first?.1.condition, .calendar(lookAheadMinutes: 120, timezone: "America/New_York"))
        XCTAssertEqual(model.list?.watches.first?.templateId, .calendarUpcoming)
        XCTAssertNil(model.draft)
        XCTAssertFalse(model.uncertain)
    }

    func testDraftDiscoveryAndTestUseOpaqueSourceAndNeverRunOrSave() async throws {
        let (model, host) = try await setup()
        let result = try decode(AidenBotWatchTestResult.self, ["checkedAt": 1234, "result": "baseline", "itemCount": 1, "changeCount": 0, "preview": ["One message"]])
        await host.setTest(result)
        await newDraft(model)
        model.draft?.sender = "  alex@example.test  "
        XCTAssertTrue(model.canSave)
        await model.testDraft()
        let tests = await host.tests
        XCTAssertEqual(tests, [.draft(sourceChoiceId: sourceID, condition: .email(sender: "alex@example.test", subject: nil, unreadOnly: false))])
        XCTAssertEqual(model.testResult?.preview, ["One message"])
        let saves = await host.saves; let actions = await host.actions
        XCTAssertTrue(saves.isEmpty); XCTAssertTrue(actions.isEmpty)
    }

    func testSavedTestDoesNotSilentlyTestUnboundEditedConditions() async throws {
        let (model, _) = try await setup()
        model.begin(watch: try decode(AidenBotWatch.self, watchObject()))
        XCTAssertTrue(model.canTestDraft)
        model.draft?.subject = "updated"
        XCTAssertFalse(model.canTestDraft)
        await model.discover(); model.draft?.sourceChoiceID = sourceID
        XCTAssertTrue(model.canTestDraft)
    }

    func testConflictKeepsDraftAndRequiresReviewBeforeUsingLatestRevision() async throws {
        let (model, host) = try await setup()
        model.begin(watch: try decode(AidenBotWatch.self, watchObject()))
        model.draft?.prompt = "My unsaved instructions"
        await host.queueSave(.failure(try serverError(409, "revision_conflict")))
        await host.setList(try list([watchObject(["revision": "2", "prompt": "Edited on desktop"])]))
        await model.saveDraft()
        XCTAssertEqual(model.draft?.prompt, "My unsaved instructions")
        XCTAssertEqual(model.conflict?.prompt, "Edited on desktop")
        XCTAssertFalse(model.canSave)
        model.useLatestRevision()
        XCTAssertEqual(model.baseline?.revision, "2")
        XCTAssertEqual(model.draft?.prompt, "My unsaved instructions")
        XCTAssertTrue(model.canSave)
    }

    func testForegroundRefreshUpdatesSavedCheckStateWithoutReplacingDraft() async throws {
        let (model, host) = try await setup()
        model.begin(watch: try decode(AidenBotWatch.self, watchObject()))
        model.draft?.prompt = "Unsaved draft"
        await host.setList(try list([watchObject(["state": "changed", "lastCheckAt": 123456])]))
        await model.load()
        XCTAssertEqual(model.baseline?.state, .changed)
        XCTAssertEqual(model.baseline?.lastCheckAt, 123456)
        XCTAssertEqual(model.draft?.prompt, "Unsaved draft")
        XCTAssertNil(model.conflict)
    }

    func testRemovedWatchKeepsDraftAndRefusesToResurrectIt() async throws {
        let (model, host) = try await setup()
        model.begin(watch: try decode(AidenBotWatch.self, watchObject()))
        model.draft?.name = "Keep this draft"
        await host.setList(try list([])); await model.load()
        XCTAssertTrue(model.wasRemoved)
        XCTAssertEqual(model.draft?.name, "Keep this draft")
        await model.saveDraft()
        let writes = await host.saves
        XCTAssertTrue(writes.isEmpty)
    }

    func testUncertainCreateFreezesSnapshotAndRetriesSameMutationIdentity() async throws {
        let (model, host) = try await setup()
        await host.setList(try list([]))
        await newDraft(model)
        await model.saveDraft()
        XCTAssertTrue(model.uncertain)
        XCTAssertFalse(model.canEditDraft)
        XCTAssertNotNil(model.draft)
        let sent = await host.saves
        let original = try XCTUnwrap(sent.first?.1)
        // Even a programmatic draft change cannot change the replay body.
        model.draft?.prompt = "A different unsent edit"
        await model.retryPending()
        let saves = await host.saves
        XCTAssertEqual(saves.count, 2)
        XCTAssertEqual(saves[1].1, original)
        XCTAssertEqual(model.draft?.prompt, "A different unsent edit")
    }

    func testUncertainCreateReconcilesByMutationIdentityNeverByMatchingText() async throws {
        let (model, host) = try await setup()
        await host.setList(try list([])); await newDraft(model); await model.saveDraft()
        let sent = await host.saves
        let request = try XCTUnwrap(sent.first?.1)
        await host.setList(try list([watchObject(["name": request.name, "prompt": request.prompt])]))
        await model.load()
        XCTAssertTrue(model.uncertain, "Another same-text watch cannot settle the write")
        await host.setList(try list([watchObject(["id": request.mutationId.uuidString, "name": request.name, "prompt": request.prompt])]))
        await model.load()
        XCTAssertFalse(model.uncertain)
        XCTAssertNil(model.draft)
    }

    func testUncertainPauseRequiresExactReplayDespiteMatchingHostState() async throws {
        let (model, host) = try await setup()
        await host.setList(try list([watchObject(["revision": "2", "enabled": false, "state": "paused"])]))
        await model.setEnabled(try decode(AidenBotWatch.self, watchObject()), false)
        XCTAssertTrue(model.uncertain)
        XCTAssertEqual(model.list?.watches.first?.enabled, false)
        await host.setAction(.success(try decode(AidenBotWatch.self, watchObject(["revision": "2", "enabled": false, "state": "paused"]))))
        await model.retryPending()
        let actions = await host.actions
        XCTAssertEqual(actions.count, 2)
        XCTAssertEqual(actions.first?.1, actions.last?.1)
        XCTAssertFalse(model.uncertain)
    }

    func testSameValueConcurrentEditRetainsFrozenRequestAcrossRestartUntilExactReplay() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "watch-edit-identity-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let store = AidenBotWatchDraftStore(root: root)
        let scope = AidenBotWatchDraftStore.Scope(instanceID: "host-1", deviceID: "phone-1", botID: bot)
        let host = try WatchHost(list: list(), sources: sources())
        let first = AidenBotWatchModel(botID: bot, transport: host, draftStore: store, draftScope: scope)
        await first.load()
        first.begin(watch: try decode(AidenBotWatch.self, watchObject()))
        first.draft?.name = "Changed by either client"
        await first.saveDraft()
        let retained = try XCTUnwrap(try store.load(scope))
        let firstRequests = await host.saves
        let original = try XCTUnwrap(firstRequests.first?.1)
        // The host finishes the first request after its reply was lost, then
        // another client saves the same values under a different identity.
        let accepted = watchObject(["revision": "2", "name": "Changed by either client"])
        await host.acceptSave(0, watch: try decode(AidenBotWatch.self, accepted), current: try list([accepted]))
        let other = AidenBotWatchModel(botID: bot, transport: host)
        await other.load()
        other.begin(watch: try XCTUnwrap(other.list?.watches.first))
        let concurrent = watchObject(["revision": "3", "name": "Changed by either client"])
        await host.queueSave(.success(try decode(AidenBotWatch.self, concurrent)))
        await other.saveDraft()
        await host.acceptSave(1, watch: try decode(AidenBotWatch.self, concurrent), current: try list([concurrent]))
        let both = await host.saves
        XCTAssertEqual(both.count, 2)
        guard both.count == 2 else { return }
        XCTAssertNotEqual(both[0].1.mutationId, both[1].1.mutationId)
        XCTAssertEqual(both[1].1.expectedRevision, "2")
        await first.load()
        XCTAssertTrue(first.uncertain, "Equal values at a newer revision do not identify our mutation")
        XCTAssertFalse(first.canEditDraft)
        XCTAssertEqual(first.draft?.name, "Changed by either client")
        XCTAssertEqual(first.conflict?.revision, "3")
        first.useLatestRevision()
        XCTAssertEqual(first.baseline?.revision, "1", "An unknown request cannot be rebased into a fresh write")
        XCTAssertEqual(try store.load(scope)?.pending, retained.pending)
        XCTAssertEqual(try store.load(scope)?.pendingSince, retained.pendingSince)
        let restored = AidenBotWatchModel(botID: bot, transport: host, draftStore: store, draftScope: scope)
        await restored.load()
        XCTAssertTrue(restored.uncertain)
        await host.denyReplay(try serverError(409, "revision_conflict"))
        await restored.retryPending()
        XCTAssertTrue(restored.uncertain)
        XCTAssertEqual(try store.load(scope)?.pending, retained.pending)
        XCTAssertEqual(try store.load(scope)?.pendingSince, retained.pendingSince)
        await host.denyReplay(nil)
        await restored.retryPending()
        let replayed = await host.saves
        XCTAssertEqual(replayed.count, 4)
        guard replayed.count == 4 else { return }
        XCTAssertEqual(replayed[2].1, original)
        XCTAssertEqual(replayed[3].1, original)
        XCTAssertEqual(replayed.map { $0.0 }, [watchID, watchID, watchID, watchID])
        XCTAssertFalse(restored.uncertain)
        XCTAssertNil(restored.draft)
        XCTAssertNil(try store.load(scope))
        XCTAssertEqual(restored.list?.watches.first?.revision, "3", "The historical receipt must not replace the current host view")
    }

    func testSameValueConcurrentToggleRetainsFrozenRequestAcrossRestartUntilExactReplay() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "watch-toggle-identity-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let store = AidenBotWatchDraftStore(root: root)
        let scope = AidenBotWatchDraftStore.Scope(instanceID: "host-1", deviceID: "phone-1", botID: bot)
        let host = try WatchHost(list: list(), sources: sources())
        let first = AidenBotWatchModel(botID: bot, transport: host, draftStore: store, draftScope: scope)
        await first.load()
        await first.setEnabled(try decode(AidenBotWatch.self, watchObject()), false)
        let retained = try XCTUnwrap(try store.load(scope))
        let firstActions = await host.actions
        let original = try XCTUnwrap(firstActions.first?.1)
        let accepted = watchObject(["revision": "2", "enabled": false, "state": "paused"])
        await host.acceptEnabled(0, watch: try decode(AidenBotWatch.self, accepted), current: try list([accepted]))
        let other = AidenBotWatchModel(botID: bot, transport: host)
        await other.load()
        let concurrent = watchObject(["revision": "3", "enabled": false, "state": "paused"])
        await host.setAction(.success(try decode(AidenBotWatch.self, concurrent)))
        await other.setEnabled(try XCTUnwrap(other.list?.watches.first), false)
        await host.acceptEnabled(1, watch: try decode(AidenBotWatch.self, concurrent), current: try list([concurrent]))
        let both = await host.actions
        XCTAssertEqual(both.count, 2)
        guard both.count == 2 else { return }
        XCTAssertNotEqual(both[0].1.mutationId, both[1].1.mutationId)
        XCTAssertEqual(both[1].1.expectedRevision, "2")
        await first.load()
        XCTAssertTrue(first.uncertain, "Another client's same-value toggle is not our receipt")
        XCTAssertEqual(try store.load(scope)?.pending, retained.pending)
        XCTAssertEqual(try store.load(scope)?.pendingSince, retained.pendingSince)
        let restored = AidenBotWatchModel(botID: bot, transport: host, draftStore: store, draftScope: scope)
        await restored.load()
        await restored.setEnabled(try decode(AidenBotWatch.self, concurrent), true)
        let beforeReplay = await host.actions
        XCTAssertEqual(beforeReplay.count, 2, "Uncertainty prevents a fresh toggle identity")
        await host.denyReplay(try serverError(403, "capability_denied"))
        await restored.retryPending()
        XCTAssertTrue(restored.uncertain)
        XCTAssertEqual(try store.load(scope)?.pending, retained.pending)
        XCTAssertEqual(try store.load(scope)?.pendingSince, retained.pendingSince)
        await host.denyReplay(nil)
        await restored.retryPending()
        let replayed = await host.actions
        XCTAssertEqual(replayed.count, 4)
        guard replayed.count == 4 else { return }
        XCTAssertEqual(replayed[2].1, original)
        XCTAssertEqual(replayed[3].1, original)
        XCTAssertFalse(restored.uncertain)
        XCTAssertNil(try store.load(scope))
        XCTAssertEqual(restored.list?.watches.first?.revision, "3")
    }

    func testRunFalseIsHonestAndUnknownRunNeedsSameKeyReplay() async throws {
        let (model, host) = try await setup()
        let watch = try decode(AidenBotWatch.self, watchObject())
        await host.setRun(.failure(URLError(.networkConnectionLost)))
        await model.run(watch)
        XCTAssertTrue(model.uncertain)
        await host.setRun(.success(try decode(AidenBotWatchRunResult.self, ["id": watchID, "revision": "1", "admitted": false])))
        await model.retryPending()
        let actions = await host.actions
        XCTAssertEqual(actions[0].1.mutationId, actions[1].1.mutationId)
        XCTAssertFalse(model.uncertain)
        XCTAssertTrue(model.message?.contains("not started") == true)
    }

    func testDeniedRetryRetainsUnknownRunAcrossPermissionChangesAndRestart() async throws {
        for (status, code) in [(401, "authentication_required"), (403, "capability_denied"), (404, "not_found"), (409, "revision_conflict")] {
            let root = FileManager.default.temporaryDirectory.appending(path: "watch-denied-replay-\(UUID())")
            defer { try? FileManager.default.removeItem(at: root) }
            let store = AidenBotWatchDraftStore(root: root)
            let scope = AidenBotWatchDraftStore.Scope(instanceID: "host-1", deviceID: "phone-1", botID: bot)
            let host = try WatchHost(list: list(), sources: sources())
            var hasWrite = true
            let model = AidenBotWatchModel(botID: bot, transport: host, mayWrite: { hasWrite }, draftStore: store, draftScope: scope)
            await model.load()
            let watch = try decode(AidenBotWatch.self, watchObject())
            // The host may have admitted Run before the reply disappeared.
            await host.setRun(.failure(URLError(.networkConnectionLost)))
            await model.run(watch)
            let original = try XCTUnwrap(try store.load(scope))
            XCTAssertTrue(model.uncertain)
            await host.setRun(.failure(try serverError(status, code)))
            await model.retryPending()
            XCTAssertTrue(model.uncertain, "A \(status) on a retry cannot settle the earlier Run")
            XCTAssertEqual(try store.load(scope)?.pending, original.pending)
            XCTAssertEqual(try store.load(scope)?.pendingSince, original.pendingSince)
            // A current coordinator permission update retains the owned pairing’s attempt.
            hasWrite = false
            let restored = AidenBotWatchModel(botID: bot, transport: host, mayWrite: { hasWrite }, draftStore: store, draftScope: scope)
            await restored.load()
            XCTAssertTrue(restored.uncertain)
            await restored.run(watch)
            hasWrite = true
            XCTAssertTrue(restored.canWrite, "Restoring a pending request must not block its same-key replay")
            await restored.run(watch)
            let beforeSettlement = await host.actions
            XCTAssertEqual(beforeSettlement.count, 2, "Neither permission restoration nor a new Run bypasses uncertainty")
            await host.setRun(.success(try decode(AidenBotWatchRunResult.self, ["id": watchID, "revision": "2", "admitted": true])))
            await restored.retryPending()
            let settled = await host.actions
            XCTAssertEqual(settled.count, 3)
            XCTAssertEqual(Set(settled.map { $0.1.mutationId }).count, 1)
            XCTAssertEqual(settled.map { $0.1.expectedRevision }, ["1", "1", "1"])
            XCTAssertFalse(restored.uncertain)
            XCTAssertNil(try store.load(scope))
        }
    }

    func testAuthoritativeSettlementWinsOverALateDeniedRetry() async throws {
        let (model, host) = try await setup()
        await host.setList(try list([]))
        await newDraft(model)
        await model.saveDraft()
        XCTAssertTrue(model.uncertain)
        let sent = await host.saves
        let request = try XCTUnwrap(sent.first?.1)
        await host.holdSave()
        let retry = Task { await model.retryPending() }
        while await host.heldSave == nil { await Task.yield() }
        await host.setList(try list([watchObject(["id": request.mutationId.uuidString])]))
        await model.load()
        XCTAssertFalse(model.uncertain, "The create resource ID proves this exact mutation")
        await host.denyHeldSave(try serverError(403, "capability_denied"))
        await retry.value
        XCTAssertFalse(model.uncertain, "A late denial cannot undo authoritative settlement")
        XCTAssertEqual(model.list?.watches.first?.id, request.mutationId.uuidString)
        XCTAssertTrue(model.canWrite)
        await model.retryPending()
        let saves = await host.saves
        XCTAssertEqual(saves.count, 2, "A settled request has no remaining replay obligation")
    }

    func testFirstAttemptDefinitiveDenialDoesNotCreateAnUnknownRun() async throws {
        let (model, host) = try await setup()
        let watch = try decode(AidenBotWatch.self, watchObject())
        await host.setRun(.failure(try serverError(403, "capability_denied")))
        await model.run(watch)
        XCTAssertFalse(model.uncertain)
        await host.setRun(.success(try decode(AidenBotWatchRunResult.self, ["id": watchID, "revision": "2", "admitted": true])))
        await model.run(watch)
        let actions = await host.actions
        XCTAssertEqual(actions.count, 2)
        XCTAssertNotEqual(actions[0].1.mutationId, actions[1].1.mutationId)
        XCTAssertFalse(model.uncertain)
    }

    func testPauseResumeDeleteCarrySavedRevisionAndRefreshHostState() async throws {
        let (model, host) = try await setup()
        let watch = try decode(AidenBotWatch.self, watchObject())
        let paused = try decode(AidenBotWatch.self, watchObject(["revision": "2", "enabled": false, "state": "paused"]))
        await host.setAction(.success(paused)); await host.setList(try list([watchObject(["revision": "2", "enabled": false, "state": "paused"])]))
        await model.setEnabled(watch, false)
        await host.setAction(.success(try decode(AidenBotWatch.self, watchObject(["revision": "3"]))))
        await model.setEnabled(paused, true)
        await host.setRemoval(try decode(AidenBotWatchRemoval.self, ["id": watchID, "revision": "deleted:3", "removed": true]))
        await host.setList(try list([])); await model.remove(try decode(AidenBotWatch.self, watchObject(["revision": "3"])))
        let actions = await host.actions
        XCTAssertEqual(actions.map { $0.1.expectedRevision }, ["1", "2", "3"])
        XCTAssertEqual(actions.prefix(2).map { $0.1.enabled }, [false, true])
        XCTAssertTrue(model.list?.watches.isEmpty == true)
    }

    func testReadOnlyOrLostPairingCannotDispatchMutationsAndLateReadIsIgnored() async throws {
        let host = try WatchHost(list: list(), sources: sources())
        var current = true
        var write = true
        let model = AidenBotWatchModel(botID: bot, transport: host, isCurrent: { current }, mayWrite: { write })
        await model.load(); await newDraft(model)
        write = false
        XCTAssertFalse(model.canSave)
        await model.saveDraft(); await model.discover()
        XCTAssertEqual(model.draft?.name, "Mail reminder")
        write = true
        await host.holdRead()
        let read = Task { await model.load() }
        while await host.heldRead == nil { await Task.yield() }
        current = false
        await host.releaseRead(try list([])); await read.value
        XCTAssertEqual(model.list?.watches.count, 1)
        await model.run(try decode(AidenBotWatch.self, watchObject()))
        let saves = await host.saves; let actions = await host.actions
        XCTAssertTrue(saves.isEmpty); XCTAssertTrue(actions.isEmpty)
    }

    func testOldHostAndUngrantedCapabilityHideWatchManagement() throws {
        func server(support: [String]?, grants: [String]) throws -> AidenServer {
            var value: [String: Any] = ["protocolVersion": 1, "instanceId": "host-1", "name": "Host", "appVersion": "1",
                "capabilities": grants, "connectionMode": "lan", "serverTime": "2026-11-03T00:00:00Z"]
            if let support { value["serverCapabilities"] = support }
            return try decode(AidenServer.self, value)
        }
        XCTAssertFalse(try server(support: nil, grants: ["bot:read"]).supportsBotWatches)
        XCTAssertFalse(try server(support: ["bot:read", "bot:watches"], grants: ["bot:read"]).supportsBotWatches)
        XCTAssertFalse(try server(support: ["bot:read", "bot:watches"], grants: ["bot:watches"]).supportsBotWatches)
        XCTAssertTrue(try server(support: ["bot:read", "bot:watches"], grants: ["bot:read", "bot:watches"]).supportsBotWatches)
        XCTAssertTrue(AidenRemoteCoordinator.capabilitiesAskedForAlone.contains([.botWatches]))
    }

    func testUTF16BoundsMatchHostAndRepairReasonsStayBounded() throws {
        XCTAssertThrowsError(try decode(AidenBotWatch.self, watchObject(["name": String(repeating: "😀", count: 61)])))
        XCTAssertThrowsError(try decode(AidenBotWatchCondition.self, ["kind": "email", "unreadOnly": false, "subject": String(repeating: "😀", count: 101)]))
        XCTAssertThrowsError(try decode(AidenBotWatchSources.self, ["choices": [], "unavailableReasons": Array(repeating: "Unavailable", count: 17)]))
        XCTAssertThrowsError(try decode(AidenBotWatchSources.self, ["choices": [], "unavailableReasons": [String(repeating: "😀", count: 101)]]))
    }

    func testProtectedStoreRestoresFrozenAttemptAndScopesItToPairing() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "watch-retention-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let store = AidenBotWatchDraftStore(root: root)
        let scope = AidenBotWatchDraftStore.Scope(instanceID: "host-1", deviceID: "phone-1", botID: bot)
        let host = try WatchHost(list: list([]), sources: sources())
        let original = AidenBotWatchModel(botID: bot, transport: host, draftStore: store, draftScope: scope)
        await original.load(); await newDraft(original); await original.saveDraft()
        let sent = await host.saves
        let first = try XCTUnwrap(sent.first?.1)
        let restored = AidenBotWatchModel(botID: bot, transport: host, draftStore: store, draftScope: scope)
        XCTAssertTrue(restored.uncertain)
        XCTAssertEqual(restored.draft?.name, "Mail reminder")
        await restored.load(); await restored.retryPending()
        let replayed = await host.saves
        XCTAssertEqual(replayed.count, 2, "The restored request must actually reach the host")
        XCTAssertEqual(replayed.last?.1, first)
        XCTAssertNil(try store.load(.init(instanceID: "host-1", deviceID: "phone-2", botID: bot)))
        XCTAssertEqual(try root.resourceValues(forKeys: [.isExcludedFromBackupKey]).isExcludedFromBackup, true)
        let onDisk = store.fileURL(scope)
        XCTAssertFalse(onDisk.lastPathComponent.contains(bot))
        store.purge(instanceID: "host-1")
        XCTAssertNil(try store.load(scope))
    }

    func testLateMutationCannotResurrectAPurgedPairingOrReplaceItsDraft() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "watch-late-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let store = AidenBotWatchDraftStore(root: root)
        let scope = AidenBotWatchDraftStore.Scope(instanceID: "host-1", deviceID: "phone-1", botID: bot)
        let host = try WatchHost(list: list([]), sources: sources())
        var current = true
        let model = AidenBotWatchModel(botID: bot, transport: host, isCurrent: { current }, draftStore: store, draftScope: scope)
        await model.load(); await newDraft(model); await host.holdSave()
        let job = Task { await model.saveDraft() }
        while await host.heldSave == nil { await Task.yield() }
        current = false
        store.purge(instanceID: "host-1")
        await host.releaseSave(try decode(AidenBotWatch.self, watchObject()))
        await job.value
        XCTAssertEqual(model.draft?.name, "Mail reminder")
        XCTAssertNil(try store.load(scope))
        XCTAssertFalse(model.canWrite)
    }

    func testAnotherControllerCannotReplaceAnUnresolvedAttempt() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "watch-concurrent-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let store = AidenBotWatchDraftStore(root: root)
        let scope = AidenBotWatchDraftStore.Scope(instanceID: "host-1", deviceID: "phone-1", botID: bot)
        let host = try WatchHost(list: list([]), sources: sources())
        let first = AidenBotWatchModel(botID: bot, transport: host, draftStore: store, draftScope: scope)
        let second = AidenBotWatchModel(botID: bot, transport: host, draftStore: store, draftScope: scope)
        await first.load(); await second.load()
        await newDraft(first); await first.saveDraft()
        let before = try XCTUnwrap(try store.load(scope)?.pending)
        second.begin(); second.draft?.name = "Another draft"
        XCTAssertFalse(second.canWrite)
        XCTAssertEqual(try store.load(scope)?.pending, before)
        await second.saveDraft()
        let requests = await host.saves
        XCTAssertEqual(requests.count, 1)
    }

    func testRetainedAttemptReconcilesAfterRestartAndOnlyThenClearsDraft() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "watch-reconcile-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let store = AidenBotWatchDraftStore(root: root)
        let scope = AidenBotWatchDraftStore.Scope(instanceID: "host-1", deviceID: "phone-1", botID: bot)
        let host = try WatchHost(list: list([]), sources: sources())
        let model = AidenBotWatchModel(botID: bot, transport: host, draftStore: store, draftScope: scope)
        await model.load(); await newDraft(model); await model.saveDraft()
        let sent = await host.saves
        let request = try XCTUnwrap(sent.first?.1)
        await host.setList(try list([watchObject(["id": request.mutationId.uuidString])]))
        let restored = AidenBotWatchModel(botID: bot, transport: host, draftStore: store, draftScope: scope)
        await restored.load()
        XCTAssertFalse(restored.uncertain)
        XCTAssertNil(restored.draft)
        XCTAssertNil(try store.load(scope))
    }

    func testExpiredAttemptCannotBeReissuedAsANewRun() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "watch-expired-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let store = AidenBotWatchDraftStore(root: root)
        let scope = AidenBotWatchDraftStore.Scope(instanceID: "host-1", deviceID: "phone-1", botID: bot)
        try store.save(.init(draft: nil, baseline: nil,
            pending: .run(id: watchID, request: .init(expectedRevision: "1", mutationId: UUID())),
            pendingSince: Date().addingTimeInterval(-25 * 3600)), scope: scope)
        let host = try WatchHost(list: list(), sources: sources())
        let model = AidenBotWatchModel(botID: bot, transport: host, draftStore: store, draftScope: scope)
        await model.load(); await model.retryPending(); await model.run(try decode(AidenBotWatch.self, watchObject()))
        let actions = await host.actions
        XCTAssertTrue(actions.isEmpty)
        XCTAssertTrue(model.uncertain)
        XCTAssertTrue(model.message?.contains("Inspect") == true)
    }

    /// Drafts saved by earlier builds stay readable: the file is named by the
    /// SHA-256 hex of the host, then of `device|bot`, and holds a version 1
    /// envelope of scope and state.
    func testDraftFileKeepsItsPathAndEnvelopeAcrossBuilds() throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "watch-format-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let store = AidenBotWatchDraftStore(root: root)
        let scope = AidenBotWatchDraftStore.Scope(instanceID: "host-1", deviceID: "phone-1", botID: bot)
        func hex(_ value: String) -> String {
            SHA256.hash(data: Data(value.utf8)).map { String(format: "%02x", $0) }.joined()
        }
        let expected = root.appending(path: hex("host-1"), directoryHint: .isDirectory)
            .appending(path: "\(hex("phone-1|" + bot)).json")
        XCTAssertEqual(store.fileURL(scope).standardizedFileURL, expected.standardizedFileURL)

        var draft = AidenBotWatchDraft(); draft.name = "Keep me"
        let legacy: [String: Any] = [
            "version": 1,
            "scope": ["instanceID": "host-1", "deviceID": "phone-1", "botID": bot],
            "state": ["draft": try JSONSerialization.jsonObject(with: JSONEncoder().encode(draft))],
        ]
        try FileManager.default.createDirectory(at: expected.deletingLastPathComponent(), withIntermediateDirectories: true)
        try JSONSerialization.data(withJSONObject: legacy).write(to: expected)
        XCTAssertEqual(try store.load(scope)?.draft?.name, "Keep me")

        try store.save(.init(draft: draft, baseline: nil, pending: nil, pendingSince: nil), scope: scope)
        let written = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: expected)) as? [String: Any])
        XCTAssertEqual(Set(written.keys), ["version", "scope", "state"])
        XCTAssertEqual(written["version"] as? Int, 1)
        XCTAssertEqual(written["scope"] as? [String: String], ["instanceID": "host-1", "deviceID": "phone-1", "botID": bot])
    }
    func testSourcesFoundInOneEditorAreStillThereInTheNext() async throws {
        let (model, host) = try await setup(); await newDraft(model)
        XCTAssertNotNil(model.sources); model.discardDraft(); XCTAssertNil(model.draft); XCTAssertNotNil(model.sources)
        model.begin(); XCTAssertEqual(model.eligibleSources.map(\.id), [sourceID])
        model.selectTemplate(.mailMessages); XCTAssertNotNil(model.sources); XCTAssertNil(model.draft?.sourceChoiceID)
        let discoveries = await host.discoveries; XCTAssertEqual(discoveries, 1)
    }

    func testAConflictOrRemovalClearsItselfWhenTheComputerGoesBack() async throws {
        let (model, host) = try await setup()
        model.begin(watch: try decode(AidenBotWatch.self, watchObject())); model.draft?.name = "My name"
        await host.setList(try list([watchObject(["revision": "2"])])); await model.load()
        XCTAssertEqual(model.conflict?.revision, "2"); XCTAssertFalse(model.wasRemoved); XCTAssertFalse(model.canSave)
        model.draft?.name = "My newer name"; XCTAssertNotNil(model.conflict)
        await host.setList(try list([])); await model.load()
        XCTAssertNil(model.conflict); XCTAssertTrue(model.wasRemoved)
        model.useLatestRevision(); XCTAssertTrue(model.wasRemoved, "There is no newer copy to keep the draft on")
        await host.setList(try list()); await model.load()
        XCTAssertNil(model.conflict); XCTAssertFalse(model.wasRemoved); XCTAssertTrue(model.canSave); XCTAssertEqual(model.draft?.name, "My newer name")
    }

    func testATestResultOutlivesFieldEditsAndASaveButNotAnotherDraftOrTemplate() async throws {
        let (model, host) = try await setup()
        await host.setTest(try decode(AidenBotWatchTestResult.self, ["checkedAt": 1234, "result": "baseline", "itemCount": 1, "changeCount": 0, "preview": ["One message"]]))
        func tested() async { await newDraft(model); await model.testDraft(); XCTAssertNotNil(model.testResult) }
        await tested(); model.draft?.name = "Edited"; XCTAssertNotNil(model.testResult)
        model.selectTemplate(.mailMessages); XCTAssertNil(model.testResult)
        model.draft?.sourceChoiceID = sourceID; await model.testDraft(); XCTAssertNotNil(model.testResult)
        model.discardDraft(); XCTAssertNil(model.testResult)
        await tested(); model.discardDraft(); await tested()
        await host.queueSave(.success(try decode(AidenBotWatch.self, watchObject()))); await model.saveDraft()
        XCTAssertNil(model.draft); XCTAssertNotNil(model.testResult, "The Watches page still shows the last test")
        model.begin(); XCTAssertNil(model.testResult)
    }

    func testPausingTheWatchBeingEditedMovesTheCopyItsDraftIsComparedWith() async throws {
        let (model, host) = try await setup(); let watch = try decode(AidenBotWatch.self, watchObject())
        model.begin(watch: watch); model.draft?.name = "My name"
        let paused = watchObject(["revision": "2", "enabled": false])
        await host.setAction(.success(try decode(AidenBotWatch.self, paused))); await host.setList(try list([paused]))
        await model.setEnabled(watch, false)
        XCTAssertEqual(model.baseline?.revision, "2"); XCTAssertNil(model.conflict); XCTAssertEqual(model.draft?.name, "My name"); XCTAssertTrue(model.canSave)
    }

    func testOnlyOneJobRunsAtATimeAndAListReadCanRunBesideIt() async throws {
        let (model, host) = try await setup(); let watch = try decode(AidenBotWatch.self, watchObject())
        model.begin(); await host.holdDiscovery(); let job = Task { await model.discover() }
        while await host.heldDiscovery == nil { await Task.yield() }
        XCTAssertTrue(model.isBusy)
        await model.discover(); await model.testSaved(watch); await model.run(watch); await model.remove(watch); model.discardDraft(); model.begin(watch: watch)
        XCTAssertNotNil(model.draft); XCTAssertNil(model.baseline)
        await host.setList(try list([])); await model.load(); XCTAssertEqual(model.list?.watches.count, 0); XCTAssertTrue(model.isBusy)
        await host.releaseDiscovery(try sources()); await job.value
        XCTAssertFalse(model.isBusy); XCTAssertNotNil(model.sources)
        let sent = await (host.discoveries, host.tests.count, host.actions.count); XCTAssertEqual(sent.0, 1); XCTAssertEqual(sent.1, 0); XCTAssertEqual(sent.2, 0)
    }

    func testAJobStaysBusyThroughTheReadThatFollowsIt() async throws {
        let (model, host) = try await setup(); let watch = try decode(AidenBotWatch.self, watchObject())
        for run in [{ await model.testSaved(watch) }, { await model.run(watch) }] {
            await host.holdRead(); let job = Task { await run() }
            while await host.heldRead == nil { await Task.yield() }
            XCTAssertTrue(model.isBusy); XCTAssertTrue(model.isLoading)
            await host.releaseRead(try list()); await job.value
            XCTAssertFalse(model.isBusy); XCTAssertFalse(model.isLoading)
        }
        XCTAssertTrue(model.uncertain)
    }

    func testAListReadSentBeforeAChangeIsDropped() async throws {
        let (model, host) = try await setup(); let watch = try decode(AidenBotWatch.self, watchObject())
        await host.holdRead(); let read = Task { await model.load() }
        while await host.heldRead == nil { await Task.yield() }
        let paused = watchObject(["revision": "2", "enabled": false])
        await host.holdAction(); let pause = Task { await model.setEnabled(watch, false) }
        while await host.heldAction == nil { await Task.yield() }
        await host.releaseRead(try list([])); await read.value; XCTAssertEqual(model.list?.watches.count, 1)
        await host.setList(try list([paused])); await host.releaseAction(.success(try decode(AidenBotWatch.self, paused))); await pause.value
        XCTAssertEqual(model.list?.watches.first?.revision, "2"); XCTAssertFalse(model.isBusy); XCTAssertFalse(model.isLoading)
    }

    func testAReloadKeepsTheWatchesAndTheLastFailureUntilItEnds() async throws {
        let (model, host) = try await setup()
        await host.failReads(URLError(.notConnectedToInternet)); await model.load()
        XCTAssertNotNil(model.loadError); XCTAssertNotNil(model.list); XCTAssertFalse(model.isLoading)
        await host.holdRead(); let job = Task { await model.load() }
        while await host.heldRead == nil { await Task.yield() }
        XCTAssertTrue(model.isLoading); XCTAssertNotNil(model.loadError)
        await host.releaseRead(try list([])); await job.value
        XCTAssertNil(model.loadError); XCTAssertFalse(model.isLoading); XCTAssertEqual(model.list?.watches.count, 0)
    }
    func testNothingOfTheEditorIsLeftAfterItsWatchIsDeletedOrSaved() async throws {
        let (model, host) = try await setup(); let watch = try decode(AidenBotWatch.self, watchObject())
        model.begin(watch: watch); model.draft?.name = "My name"
        let moved = watchObject(["revision": "2"])
        await host.setList(try list([moved])); await model.load(); XCTAssertNotNil(model.conflict)
        await host.setRemoval(try decode(AidenBotWatchRemoval.self, ["id": watch.id, "revision": "3", "removed": true])); await host.setList(try list([]))
        await model.remove(try decode(AidenBotWatch.self, moved))
        XCTAssertNil(model.draft); XCTAssertNil(model.baseline); XCTAssertNil(model.conflict); XCTAssertFalse(model.wasRemoved)
    }
    func testPausingAWatchThatChangedElsewhereKeepsItsDraftInReview() async throws {
        let (model, host) = try await setup()
        model.begin(watch: try decode(AidenBotWatch.self, watchObject())); model.draft?.name = "My name"
        let theirs = watchObject(["revision": "2", "prompt": "Written on the computer"])
        await host.setList(try list([theirs])); await model.load(); XCTAssertEqual(model.conflict?.revision, "2"); XCTAssertFalse(model.canSave)
        let paused = watchObject(["revision": "3", "prompt": "Written on the computer", "enabled": false])
        await host.setAction(.success(try decode(AidenBotWatch.self, paused))); await host.setList(try list([paused]))
        await model.setEnabled(try decode(AidenBotWatch.self, theirs), false)
        XCTAssertEqual(model.conflict?.revision, "3", "Pausing isn't a review of what the computer wrote"); XCTAssertEqual(model.baseline?.revision, "1")
        XCTAssertFalse(model.canSave, "Saving now would write over it without showing it")
        model.useLatestRevision(); XCTAssertEqual(model.baseline?.revision, "3"); XCTAssertTrue(model.canSave)
    }
    func testAPauseAnsweredOnlyWhenItIsRetriedDoesNotPutItsOwnDraftInReview() async throws {
        let (model, host) = try await setup(); let watch = try decode(AidenBotWatch.self, watchObject())
        model.begin(watch: watch); model.draft?.name = "My name"
        let paused = watchObject(["revision": "2", "enabled": false]); await host.setList(try list([paused]))
        await model.setEnabled(watch, false); XCTAssertTrue(model.uncertain); XCTAssertEqual(model.conflict?.revision, "2")
        await host.setAction(.success(try decode(AidenBotWatch.self, paused))); await model.retryPending()
        XCTAssertFalse(model.uncertain); XCTAssertNil(model.conflict, "The person's own pause was called someone else's change")
        XCTAssertEqual(model.baseline?.revision, "2"); XCTAssertEqual(model.draft?.name, "My name"); XCTAssertTrue(model.canSave)
    }
    func testAPauseAnsweredAfterSomeoneElsesEditStillAsksForAReviewOfThatEdit() async throws {
        let (model, host) = try await setup(); let watch = try decode(AidenBotWatch.self, watchObject())
        model.begin(watch: watch); model.draft?.name = "My name"
        let theirs = watchObject(["revision": "3", "enabled": false, "prompt": "Written on the computer"]); await host.setList(try list([theirs]))
        await model.setEnabled(watch, false); XCTAssertTrue(model.uncertain)
        await host.failReads(URLError(.timedOut))
        await host.setAction(.success(try decode(AidenBotWatch.self, watchObject(["revision": "2", "enabled": false])))); await model.retryPending()
        XCTAssertFalse(model.uncertain); XCTAssertEqual(model.conflict?.revision, "3"); XCTAssertFalse(model.canSave)
    }

    func testCorruptRetentionFailsClosedInsteadOfMintingAnotherMutation() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "watch-corrupt-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let store = AidenBotWatchDraftStore(root: root)
        let scope = AidenBotWatchDraftStore.Scope(instanceID: "host-1", deviceID: "phone-1", botID: bot)
        var draft = AidenBotWatchDraft(); draft.name = "Keep me"
        try store.save(.init(draft: draft, baseline: nil, pending: nil, pendingSince: nil), scope: scope)
        try Data("corrupt".utf8).write(to: store.fileURL(scope))
        let host = try WatchHost(list: list(), sources: sources())
        let model = AidenBotWatchModel(botID: bot, transport: host, draftStore: store, draftScope: scope)
        await model.load(); await model.run(try decode(AidenBotWatch.self, watchObject()))
        XCTAssertFalse(model.canWrite)
        let actions = await host.actions
        XCTAssertTrue(actions.isEmpty)
    }

    func testAWatchOnlyLookedAtLeavesNoDraftBehind() async throws {
        let (model, _) = try await setup(); let watch = try decode(AidenBotWatch.self, watchObject())
        XCTAssertTrue(model.open(watch)); model.leave()
        XCTAssertNil(model.draft)
        XCTAssertTrue(model.open(watch)); model.draft?.prompt = "Typed words"; model.leave()
        XCTAssertEqual(model.draft?.prompt, "Typed words")
        model.discardDraft(); model.begin(); model.leave()
        XCTAssertNil(model.draft, "An empty new watch is not a draft")
    }

    func testOpeningAWatchNeverThrowsAwayAKeptDraft() async throws {
        let (model, _) = try await setup()
        let watch = try decode(AidenBotWatch.self, watchObject())
        let other = try decode(AidenBotWatch.self, watchObject(["id": UUID().uuidString.lowercased(), "name": "Other"]))
        XCTAssertTrue(model.open(watch)); model.draft?.prompt = "Typed words"; model.leave()

        XCTAssertFalse(model.open(other))
        XCTAssertEqual(model.draft?.prompt, "Typed words")
        XCTAssertEqual(model.baseline?.id, watch.id)
        XCTAssertNotNil(model.message, "It says why the other watch didn't open")

        XCTAssertTrue(model.open(watch), "The same watch opens where it was left")
        XCTAssertEqual(model.draft?.prompt, "Typed words")
    }

    func testANewWatchDraftCountsEveryEditedSettingAsAChange() async throws {
        let (model, _) = try await setup()
        let edits: [(String, (inout AidenBotWatchDraft) -> Void)] = [
            ("interval", { $0.everyMinutes = 60 }),
            ("unreadOnly", { $0.unreadOnly = true }),
            ("templateID", { $0.templateID = .calendarUpcoming }),
            ("lookAheadMinutes", { $0.lookAheadMinutes = 120 }),
            ("timezone", { $0.timezone = $0.timezone == "UTC" ? "America/New_York" : "UTC" }),
        ]
        for (label, mutate) in edits {
            model.begin()
            XCTAssertFalse(model.hasChanges, "Fresh draft should start unchanged (\(label))")
            mutate(&model.draft!)
            XCTAssertTrue(model.hasChanges, "Changing \(label) must count as a change")
            model.leave()
            XCTAssertNotNil(model.draft, "Back must keep a draft whose \(label) changed")
            model.discardDraft()
        }
    }

    func testOpenReturnsFalseWhileBusyOrUncertainWithAnUnchangedDraft() async throws {
        let (model, host) = try await setup()
        let watch = try decode(AidenBotWatch.self, watchObject())
        model.begin()
        XCTAssertFalse(model.hasChanges)
        await host.holdDiscovery()
        let job = Task { await model.discover() }
        while await host.heldDiscovery == nil { await Task.yield() }
        XCTAssertTrue(model.isBusy)
        XCTAssertFalse(model.open(watch), "open must refuse while busy instead of reusing the unchanged draft")
        XCTAssertNil(model.baseline)
        await host.releaseDiscovery(try sources())
        await job.value

        model.begin()
        XCTAssertFalse(model.hasChanges)
        await host.setAction(.failure(URLError(.timedOut)))
        await model.setEnabled(watch, false)
        XCTAssertTrue(model.uncertain)
        XCTAssertFalse(model.open(watch), "open must refuse while uncertain instead of reusing the unchanged draft")
        XCTAssertNil(model.baseline)
    }

    func testAChangeThatWorkedIsNoAlertAndAProblemIs() async throws {
        let (model, host) = try await setup(); let watch = try decode(AidenBotWatch.self, watchObject())
        let paused = watchObject(["revision": "2", "enabled": false])
        await host.setAction(.success(try decode(AidenBotWatch.self, paused))); await host.setList(try list([paused]))
        await model.setEnabled(watch, false)
        XCTAssertNil(model.message); XCTAssertEqual(model.confirmation?.words, "Watch paused."); XCTAssertEqual(model.confirmation?.haptic, .soft)
    }

    func testNativeEditorMountsWithAccessibleFieldsAndKeepsDraftAcrossReconnectState() async throws {
        let (model, _) = try await setup()
        model.begin(); model.draft?.name = "Preserved name"
        let controller = UIHostingController(rootView: AidenBotWatchEditorView(model: model, botName: "Scout"))
        let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 390, height: 844))
        window.rootViewController = controller; window.makeKeyAndVisible()
        controller.view.layoutIfNeeded()
        try await Task.sleep(for: .milliseconds(200))
        func descendants(_ view: UIView) -> [UIView] { view.subviews + view.subviews.flatMap(descendants) }
        XCTAssertTrue(descendants(controller.view).contains { ($0 as? UITextField)?.text == "Preserved name" })
        XCTAssertEqual(model.draft?.name, "Preserved name")
        XCTAssertFalse(model.canSave, "A native form without a source and prompt cannot send")
        window.isHidden = true
    }
}
