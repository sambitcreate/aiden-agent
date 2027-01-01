#if DEBUG
import os
import UserNotifications
import XCTest
@testable import AidenOnTheGo

/// The Scheduled page through the model it reads: the order of its rows,
/// what each row's trailing edge says, and switches that move at once and
/// save in the background against the demo Studio Mac.
@MainActor
final class AidenScheduledListTests: XCTestCase {
    private var responder = AidenDemoResponder()
    private var root: URL!

    override func setUp() {
        super.setUp()
        responder = AidenDemoResponder()
        root = FileManager.default.temporaryDirectory
            .appending(path: "AidenScheduledListTests-\(UUID().uuidString)", directoryHint: .isDirectory)
    }

    override func tearDown() {
        try? FileManager.default.removeItem(at: root)
        super.tearDown()
    }

    private func makeModel() async throws -> AidenScheduledTasksModel {
        let coordinator = AidenDemoHosts.coordinator(
            .full,
            responder: responder,
            machinePreferences: AidenMachinePreferencesStore(defaults: AidenDemoHosts.isolatedDefaults())
        )
        await coordinator.start()
        let model = AidenScheduledTasksModel(
            coordinator: coordinator,
            cache: AidenScheduledTaskCache(root: root),
            notifier: AidenScheduledRunNotifier(defaults: AidenDemoHosts.isolatedDefaults(), center: SilentAlertCenter())
        )
        await model.load()
        XCTAssertTrue(model.canManageSchedules, "the demo Studio Mac lets this phone change its schedules")
        XCTAssertFalse(model.tasks.isEmpty)
        return model
    }

    private func task(_ id: String, in model: AidenScheduledTasksModel) throws -> AidenScheduledTask {
        try XCTUnwrap(model.tasks.first { $0.id == id }, id)
    }

    private func posts(_ path: String) -> Int {
        responder.requests(instanceId: "studio").filter { $0 == "POST \(path)" }.count
    }

    private func waitUntil(_ what: String, _ condition: () -> Bool) async throws {
        let deadline = ContinuousClock.now + .seconds(5)
        while !condition() {
            guard ContinuousClock.now < deadline else { return XCTFail("Timed out: \(what)") }
            try await Task.sleep(for: .milliseconds(10))
        }
    }

    private func refuseTheList() {
        responder.reply(
            instanceId: "studio", path: "/scheduled-tasks", status: 500,
            json: Data(#"{"error":{"code":"internal_error","message":"The list could not be read.","requestId":"r1","retryable":true}}"#.utf8)
        )
    }

    private let pausePath = "/scheduled-tasks/task_morning_brief/pause"
    private let resumePath = "/scheduled-tasks/task_morning_brief/resume"

    // MARK: Rows

    private typealias Status = AidenScheduledTaskRow.Status

    func testRowsReadByNameAndSayWhenATaskIsRunningOrItsLastRunFailed() async throws {
        let model = try await makeModel()

        XCTAssertEqual(
            model.tasksByName.map(\.name),
            ["Back up notes", "Morning brief", "Nightly test sweep", "Triage new issues"]
        )
        let status = { (id: String) in
            AidenScheduledTaskRow.Status.resolve(try self.task(id, in: model), enabled: model.pendingEnabled[id])
        }
        XCTAssertEqual(try status("task_morning_brief"), Status(isOn: true))
        XCTAssertEqual(try status("task_backup_notes"), Status(isOn: false))
        XCTAssertEqual(try status("task_inbox_triage"), Status(isOn: true, word: .running))
        XCTAssertEqual(try status("task_test_sweep"), Status(isOn: true, word: .failed))
    }

    func testATaskWhoseLastRunFailedCanBePausedAndResumedFromItsSwitch() async throws {
        let model = try await makeModel()
        let id = "task_test_sweep"
        let status = { AidenScheduledTaskRow.Status.resolve(try self.task(id, in: model), enabled: model.pendingEnabled[id]) }

        await model.setEnabled(try task(id, in: model), false)
        XCTAssertEqual(posts("/scheduled-tasks/\(id)/pause"), 1)
        XCTAssertEqual(try status(), Status(isOn: false, word: .failed))

        // Turning it back on, as after the Mac paused it for the failure, still
        // leaves a switch the person can turn off again.
        await model.setEnabled(try task(id, in: model), true)
        XCTAssertEqual(posts("/scheduled-tasks/\(id)/resume"), 1)
        XCTAssertEqual(try status(), Status(isOn: true, word: .failed))
        await model.setEnabled(try task(id, in: model), false)
        XCTAssertEqual(posts("/scheduled-tasks/\(id)/pause"), 2)
        XCTAssertFalse(try task(id, in: model).enabled)
    }

    func testThePageSaysThereAreNoTasksOnlyOnceItKnows() {
        typealias Content = AidenScheduledListContent
        func content(canRead: Bool = true, isOffline: Bool = false, hasRead: Bool = false, failure: String? = nil, tasks: Int = 0) -> Content {
            .resolve(canRead: canRead, isOffline: isOffline, hasRead: hasRead, failure: failure, taskCount: tasks)
        }
        XCTAssertEqual(content(), .loading)
        XCTAssertEqual(content(hasRead: true), .empty)
        XCTAssertEqual(content(failure: "Timed out."), .unread("Timed out."))
        guard case .unread = content(isOffline: true) else { return XCTFail("offline with nothing saved isn't an empty list") }
        XCTAssertEqual(content(isOffline: true, hasRead: true, tasks: 3), .tasks)
        XCTAssertEqual(content(canRead: false, hasRead: true, tasks: 3), .noAccess)
    }

    func testAFirstReadThatFailsIsNotAnEmptyList() async throws {
        let coordinator = AidenDemoHosts.coordinator(
            .full,
            responder: responder,
            machinePreferences: AidenMachinePreferencesStore(defaults: AidenDemoHosts.isolatedDefaults())
        )
        await coordinator.start()
        refuseTheList()
        let model = AidenScheduledTasksModel(
            coordinator: coordinator,
            cache: AidenScheduledTaskCache(root: root),
            notifier: AidenScheduledRunNotifier(defaults: AidenDemoHosts.isolatedDefaults(), center: SilentAlertCenter())
        )
        await model.load()
        XCTAssertFalse(model.hasRead)
        XCTAssertNotNil(model.loadFailure, "the page says it in place")
        XCTAssertNil(model.presentedError, "and not in an alert as well")

        responder.reply(instanceId: "studio", path: "/scheduled-tasks", status: 200, json: Data(#"{"tasks":[]}"#.utf8))
        await model.load()
        XCTAssertTrue(model.hasRead)
        XCTAssertNil(model.loadFailure)
    }

    func testAComputerStillConnectingIsNotCalledOffline() async throws {
        let coordinator = AidenDemoHosts.coordinator(
            .full,
            responder: responder,
            machinePreferences: AidenMachinePreferencesStore(defaults: AidenDemoHosts.isolatedDefaults())
        )
        let model = AidenScheduledTasksModel(
            coordinator: coordinator,
            cache: AidenScheduledTaskCache(root: root),
            notifier: AidenScheduledRunNotifier(defaults: AidenDemoHosts.isolatedDefaults(), center: SilentAlertCenter())
        )
        XCTAssertFalse(model.isConnected)
        XCTAssertFalse(model.isOffline, "it has not had its chance to answer")

        responder.reply(instanceId: "studio", path: "/server", status: 503, json: Data("{}".utf8))
        await coordinator.start()
        XCTAssertFalse(model.isConnected)
        XCTAssertTrue(model.isOffline, "it was asked and did not answer")
    }

    func testATasksPageNamesItsWorkspace() async throws {
        let model = try await makeModel()
        XCTAssertEqual(model.workspaceName(try task("task_morning_brief", in: model).workspaceId), "Aiden Agent")
        XCTAssertEqual(model.workspaceName(nil), "No workspace")
        XCTAssertEqual(model.workspaceName("workspace_gone"), "Unavailable workspace")
    }

    func testAPastRunSaysOnlyWhatWentWrong() {
        func status(_ status: String, code: String? = nil) -> AidenRowStatus? {
            AidenScheduledTaskPresentation.status(of: AidenScheduledRun(
                id: "run", taskId: "task", status: status, startedAt: .now, finishedAt: .now, summary: nil, errorCode: code
            ))
        }
        XCTAssertNil(status("succeeded"))
        XCTAssertEqual(status("failed", code: "execution_failed"), AidenRowStatus("Failed", tone: .danger))
        XCTAssertEqual(status("failed", code: "blocked"), AidenRowStatus("Blocked", tone: .warning))
        XCTAssertEqual(status("skipped")?.text, "Skipped", "a newer computer's word still shows")
    }

    func testTimesNearTodayReadAsDays() {
        let english = Locale(identifier: "en_US")
        let tomorrow = Calendar.current.date(byAdding: .day, value: 1, to: .now)!
        XCTAssertTrue(AidenScheduledTaskPresentation.moment(.now, locale: english).hasPrefix("Today at "))
        XCTAssertTrue(AidenScheduledTaskPresentation.moment(tomorrow, locale: english).hasPrefix("Tomorrow at "))
    }

    // MARK: Switches

    func testAFlippedSwitchMovesAtOnceAndTheMacCatchesUp() async throws {
        let model = try await makeModel()
        let morning = try task("task_morning_brief", in: model)
        let release = responder.hold(instanceId: "studio", path: pausePath)
        defer { release() }

        let save = Task { await model.setEnabled(morning, false) }
        try await waitUntil("the pause to reach the Mac") { posts(pausePath) == 1 }

        XCTAssertFalse(model.isEnabled(morning), "the switch reads off while the Mac is still answering")
        XCTAssertTrue(try task("task_morning_brief", in: model).enabled, "the stored task is unchanged until the answer")
        XCTAssertFalse(model.isMutating, "a flip does not hold up the page's other changes")

        release()
        await save.value

        XCTAssertFalse(try task("task_morning_brief", in: model).enabled)
        XCTAssertNil(model.pendingEnabled["task_morning_brief"])
        XCTAssertNil(model.presentedError)
    }

    func testFlipsMadeWhileASaveIsOutSendOneMoreOnlyForTheLastChoice() async throws {
        let model = try await makeModel()
        let morning = try task("task_morning_brief", in: model)
        let release = responder.hold(instanceId: "studio", path: pausePath)
        defer { release() }

        let save = Task { await model.setEnabled(morning, false) }
        try await waitUntil("the pause to reach the Mac") { posts(pausePath) == 1 }
        await model.setEnabled(morning, true)
        await model.setEnabled(morning, false)
        await model.setEnabled(morning, true)
        XCTAssertTrue(model.isEnabled(morning), "the switch shows the last flip")

        release()
        await save.value

        XCTAssertEqual(posts(pausePath), 1)
        XCTAssertEqual(posts(resumePath), 1, "one resume brings the Mac to the last choice")
        XCTAssertTrue(try task("task_morning_brief", in: model).enabled)
        XCTAssertNil(model.pendingEnabled["task_morning_brief"])
    }

    func testFlippingBackBeforeTheSaveLandsSendsNothingMoreOnceItMatches() async throws {
        let model = try await makeModel()
        let morning = try task("task_morning_brief", in: model)
        let release = responder.hold(instanceId: "studio", path: pausePath)
        defer { release() }

        let save = Task { await model.setEnabled(morning, false) }
        try await waitUntil("the pause to reach the Mac") { posts(pausePath) == 1 }
        await model.setEnabled(morning, true)
        await model.setEnabled(morning, false)

        release()
        await save.value

        XCTAssertEqual(posts(pausePath), 1)
        XCTAssertEqual(posts(resumePath), 0, "the Mac already has the last choice")
        XCTAssertFalse(try task("task_morning_brief", in: model).enabled)
    }

    func testARefusedSavePutsTheSwitchBackAndSaysWhy() async throws {
        let model = try await makeModel()
        let morning = try task("task_morning_brief", in: model)
        responder.reply(
            instanceId: "studio", method: "POST", path: pausePath, status: 409,
            json: Data(#"{"error":{"code":"revision_conflict","message":"The task changed on the computer.","requestId":"r1","retryable":false}}"#.utf8)
        )

        await model.setEnabled(morning, false)

        XCTAssertTrue(model.isEnabled(morning), "the switch goes back to on")
        XCTAssertTrue(try task("task_morning_brief", in: model).enabled)
        XCTAssertNotNil(model.presentedError)
    }

    func testAMacThatKeepsTheOldValueIsAskedOnceThenBelieved() async throws {
        let model = try await makeModel()
        let morning = try task("task_morning_brief", in: model)
        // The Mac answers the pause with the task still on.
        let encoder = JSONEncoder()
        encoder.dateEncodingStrategy = .iso8601
        responder.reply(instanceId: "studio", method: "POST", path: pausePath, status: 202, json: try encoder.encode(morning))

        await model.setEnabled(morning, false)

        XCTAssertEqual(posts(pausePath), 1, "one pause, not one after another")
        XCTAssertNil(model.pendingEnabled["task_morning_brief"])
        XCTAssertTrue(model.isEnabled(morning), "the switch shows what the Mac kept")
    }

    func testAFlipIsNotTakenWhileAnotherChangeToTheTasksIsOut() async throws {
        let model = try await makeModel()
        let morning = try task("task_morning_brief", in: model)
        let runPath = "/scheduled-tasks/task_morning_brief/run"
        let release = responder.hold(instanceId: "studio", path: runPath)
        defer { release() }

        let run = Task { await model.run(morning) }
        try await waitUntil("the run to reach the Mac") { posts(runPath) == 1 }
        XCTAssertTrue(model.isMutating)

        await model.setEnabled(morning, false)

        XCTAssertEqual(posts(pausePath), 0, "the pause would race the run's revision")
        XCTAssertTrue(model.isEnabled(morning))
        release()
        await run.value
    }

    func testARunTappedWhileAFlipIsOutWaitsAndGoesOutAgainstTheFlipsRevision() async throws {
        let model = try await makeModel()
        let morning = try task("task_morning_brief", in: model)
        let runPath = "/scheduled-tasks/task_morning_brief/run"
        // The Mac gives the paused task a new revision, as it does for every save.
        var paused = try XCTUnwrap(JSONSerialization.jsonObject(with: try encoded(morning)) as? [String: Any])
        paused["enabled"] = false
        paused["revision"] = "rev_after_pause"
        responder.reply(
            instanceId: "studio", method: "POST", path: pausePath, status: 202,
            json: try JSONSerialization.data(withJSONObject: paused)
        )
        responder.reply(
            instanceId: "studio", method: "POST", path: runPath, status: 202,
            json: Data(#"{"taskId":"task_morning_brief","runId":"run_after_pause","status":"accepted","acceptedAt":"2026-11-27T12:00:00.000Z"}"#.utf8)
        )
        let release = responder.hold(instanceId: "studio", path: pausePath)
        defer { release() }

        let flip = Task { await model.setEnabled(morning, false) }
        try await waitUntil("the pause to reach the Mac") { posts(pausePath) == 1 }
        // Run now, from the page that still holds the task as it was before the pause.
        let run = Task { await model.run(morning) }
        try await Task.sleep(for: .milliseconds(100))
        XCTAssertEqual(posts(runPath), 0, "the run waits for the pause")

        release()
        await flip.value
        await run.value

        XCTAssertEqual(responder.revisions(instanceId: "studio", path: runPath), ["rev_after_pause"])
        XCTAssertNil(model.presentedError)
        XCTAssertNotNil(model.outcomeMessage, "the run was accepted")
    }

    func testADeleteTappedWhileAFlipIsOutIsNotSentWhenTheFlipFails() async throws {
        let model = try await makeModel()
        let morning = try task("task_morning_brief", in: model)
        let taskPath = "/scheduled-tasks/task_morning_brief"
        responder.reply(
            instanceId: "studio", method: "POST", path: pausePath, status: 409,
            json: Data(#"{"error":{"code":"revision_conflict","message":"The task changed on the computer.","requestId":"r1","retryable":false}}"#.utf8)
        )
        let release = responder.hold(instanceId: "studio", path: pausePath)
        defer { release() }

        let flip = Task { await model.setEnabled(morning, false) }
        try await waitUntil("the pause to reach the Mac") { posts(pausePath) == 1 }
        let remove = Task { await model.remove(morning) }
        try await Task.sleep(for: .milliseconds(100))

        release()
        await flip.value
        let removed = await remove.value

        XCTAssertFalse(removed)
        XCTAssertFalse(responder.requests(instanceId: "studio").contains("DELETE \(taskPath)"))
        XCTAssertNotNil(try? task("task_morning_brief", in: model), "the task stays")
        XCTAssertNotNil(model.presentedError, "the pause's failure is what the page says")
    }

    private func encoded(_ task: AidenScheduledTask) throws -> Data {
        let encoder = JSONEncoder()
        encoder.dateEncodingStrategy = .iso8601
        return try encoder.encode(task)
    }

    func testFlippingOneTaskDoesNotWaitOnAnother() async throws {
        let model = try await makeModel()
        let morning = try task("task_morning_brief", in: model)
        let backup = try task("task_backup_notes", in: model)
        let release = responder.hold(instanceId: "studio", path: pausePath)
        defer { release() }

        let held = Task { await model.setEnabled(morning, false) }
        try await waitUntil("the pause to reach the Mac") { posts(pausePath) == 1 }
        await model.setEnabled(backup, true)

        XCTAssertTrue(try task("task_backup_notes", in: model).enabled, "the other task saved while the first was out")
        release()
        await held.value
    }

    // MARK: Reading the list again

    /// The list as the computer would send it, newest last: the first answer
    /// has the brief on, later ones have it paused.
    private func serveChangingList(from model: AidenScheduledTasksModel) throws -> @Sendable () -> Int {
        let encoder = JSONEncoder()
        encoder.dateEncodingStrategy = .iso8601
        let before = model.tasks
        var rows = try before.map { try XCTUnwrap(JSONSerialization.jsonObject(with: encoder.encode($0)) as? [String: Any]) }
        let old = try JSONSerialization.data(withJSONObject: ["tasks": rows])
        for index in rows.indices where rows[index]["id"] as? String == "task_morning_brief" {
            rows[index]["enabled"] = false
        }
        let new = try JSONSerialization.data(withJSONObject: ["tasks": rows])
        let reads = OSAllocatedUnfairLock(initialState: 0)
        responder.reply(instanceId: "studio", path: "/scheduled-tasks", status: 200) { _ in
            reads.withLock { $0 += 1; return $0 } == 1 ? old : new
        }
        return { reads.withLock { $0 } }
    }

    private func listReads() -> Int {
        responder.requests(instanceId: "studio").filter { $0 == "GET /scheduled-tasks" }.count
    }

    func testAListReadBeforeAPauseDoesNotTurnTheTaskBackOn() async throws {
        let model = try await makeModel()
        let morning = try task("task_morning_brief", in: model)
        _ = try serveChangingList(from: model)
        let before = listReads()
        let release = responder.hold(instanceId: "studio", path: "/scheduled-tasks")
        defer { release() }

        let refresh = Task { await model.load() }
        try await waitUntil("the list to be asked for") { listReads() == before + 1 }
        await model.setEnabled(morning, false)
        XCTAssertFalse(try task("task_morning_brief", in: model).enabled)
        release()
        await refresh.value

        XCTAssertFalse(try task("task_morning_brief", in: model).enabled, "the older list undid the pause")
    }

    func testAReloadAfterARunIsNotDroppedBecauseTheListWasBeingRead() async throws {
        let model = try await makeModel()
        let morning = try task("task_morning_brief", in: model)
        responder.reply(
            instanceId: "studio", method: "POST", path: "/scheduled-tasks/task_morning_brief/run", status: 202,
            json: Data(#"{"taskId":"task_morning_brief","runId":"run_reload_again","status":"accepted","acceptedAt":"2026-11-27T12:00:00.000Z"}"#.utf8)
        )
        let before = listReads()
        let release = responder.hold(instanceId: "studio", path: "/scheduled-tasks")
        defer { release() }
        let refresh = Task { await model.load() }
        try await waitUntil("the list to be asked for") { listReads() == before + 1 }
        let run = Task { await model.run(morning) }
        try await waitUntil("the run to be accepted") { model.outcomeMessage != nil }
        release()
        await refresh.value
        await run.value

        XCTAssertEqual(listReads(), before + 2, "the list is read once more, after the run")
    }

    func testAReadThatIsGivenUpShowsNoError() async throws {
        let model = try await makeModel()
        let before = listReads()
        let release = responder.hold(instanceId: "studio", path: "/scheduled-tasks")
        let refresh = Task { await model.load() }
        try await waitUntil("the list to be asked for") { listReads() == before + 1 }
        refresh.cancel()
        try await Task.sleep(for: .milliseconds(100))
        release()
        await refresh.value
        XCTAssertNil(model.presentedError)
        XCTAssertFalse(model.isLoading)
    }

    func testAFailedReadSaysWhyAndKeepsTheTasks() async throws {
        let model = try await makeModel()
        let names = model.tasksByName.map(\.name)
        refuseTheList()
        await model.load()
        XCTAssertNotNil(model.presentedError)
        XCTAssertEqual(model.tasksByName.map(\.name), names)
        XCTAssertFalse(model.hasCurrentMcpInventory, "a legacy task can't be edited over connectors that may have changed")
    }
}

/// Answers the permission question at once, so a load never waits on a prompt.
private final class SilentAlertCenter: AidenRunAlertCenter {
    func currentAuthorizationStatus() async -> UNAuthorizationStatus { .denied }
    func requestAlertAuthorization() async -> Bool { false }
    func add(_ request: UNNotificationRequest) async throws {}
}
#endif
