#if DEBUG
import XCTest
@testable import AidenOnTheGo

/// A clock that moves only when a test moves it, so the debounce is tested
/// without waiting.
final class AidenManualClock: Clock, @unchecked Sendable {
    struct Instant: InstantProtocol {
        var offset: Duration

        func advanced(by duration: Duration) -> Instant { Instant(offset: offset + duration) }
        func duration(to other: Instant) -> Duration { other.offset - offset }
        static func < (left: Instant, right: Instant) -> Bool { left.offset < right.offset }
    }

    private struct Sleeper {
        let deadline: Instant
        let continuation: CheckedContinuation<Void, Error>
    }

    private let lock = NSLock()
    private var current = Instant(offset: .zero)
    private var sleepers: [UUID: Sleeper] = [:]

    var now: Instant {
        lock.lock()
        defer { lock.unlock() }
        return current
    }

    var minimumResolution: Duration { .zero }

    /// How many `sleep` calls are waiting for time to pass.
    var sleeperCount: Int {
        lock.lock()
        defer { lock.unlock() }
        return sleepers.count
    }

    func sleep(until deadline: Instant, tolerance: Duration?) async throws {
        let id = UUID()
        try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, Error>) in
                lock.lock()
                if Task.isCancelled {
                    lock.unlock()
                    continuation.resume(throwing: CancellationError())
                } else if deadline <= current {
                    lock.unlock()
                    continuation.resume()
                } else {
                    sleepers[id] = Sleeper(deadline: deadline, continuation: continuation)
                    lock.unlock()
                }
            }
        } onCancel: {
            lock.lock()
            let sleeper = sleepers.removeValue(forKey: id)
            lock.unlock()
            sleeper?.continuation.resume(throwing: CancellationError())
        }
    }

    func advance(by duration: Duration) {
        lock.lock()
        current = current.advanced(by: duration)
        let due = sleepers.filter { $0.value.deadline <= current }
        due.keys.forEach { sleepers[$0] = nil }
        lock.unlock()
        due.values.forEach { $0.continuation.resume() }
    }
}

@MainActor
final class AidenSearchModelTests: XCTestCase {
    private let now = Date(timeIntervalSince1970: 1_787_100_000)
    private let clock = AidenManualClock()
    private let desk = AidenBotDesk()
    private let onScreenView = NSObject()
    private var machineList: [AidenSearchMachine] = []
    private var snapshots: [AidenHostInboxSnapshot] = []
    private var preferences = AidenMachinePreferencesStore(defaults: AidenDemoHosts.isolatedDefaults())

    /// The real machine source and a model over it.
    private func realModel(_ coordinator: AidenRemoteCoordinator) -> AidenSearchModel {
        let preferences = preferences
        return AidenSearchModel(
            chatInput: { AidenSearchChatInput(snapshots: []) },
            machines: { AidenSearchMachine.machines(in: coordinator, preferences: preferences) },
            clock: clock
        )
    }

    // MARK: Fixtures

    private func chat(_ id: String, _ title: String, minutesAgo: Double = 5) -> AidenChatSummary {
        let updated = now.addingTimeInterval(-minutesAgo * 60)
        return AidenChatSummary(
            id: id, workspaceId: "default", title: title, titlePending: false,
            createdAt: updated.addingTimeInterval(-60), updatedAt: updated,
            revision: "rev-\(id)", activity: .idle
        )
    }

    private func snapshot(_ instanceId: String, _ chats: [AidenChatSummary], online: Bool = true) -> AidenHostInboxSnapshot {
        AidenHostInboxSnapshot(
            instanceId: instanceId, deviceId: "phone", chats: chats,
            workspaceNames: ["default": "Project"], isOnline: online, isBlocked: false, fetchedAt: now
        )
    }

    private func machine(
        _ id: String,
        _ name: String,
        canReadBots: Bool = true,
        isConnected: Bool = true,
        isBlocked: Bool = false
    ) -> AidenSearchMachine {
        let desk = desk
        return AidenSearchMachine(
            instanceId: id, deviceId: "phone", name: name,
            canReadBots: canReadBots, isConnected: isConnected, isBlocked: isBlocked,
            searchBots: { query in try await desk.search(machine: id, query: query) }
        )
    }

    private func conversation(_ chatId: String, bot botId: String = "bot_scout", title: String, minutesAgo: Double = 10) -> AidenBotConversationItem {
        let stamp = ISO8601DateFormatter.fractional.string(from: now.addingTimeInterval(-minutesAgo * 60))
        let object: [String: Any] = [
            "chatId": chatId, "botId": botId, "title": title, "preview": "About \(title)",
            "activityState": "idle", "canRespondToApproval": false,
            "createdAt": stamp, "updatedAt": stamp, "revision": "rev-\(chatId)",
        ]
        // Built from literals above.
        let data = try! JSONSerialization.data(withJSONObject: object)
        return try! AidenRemoteJSONDecoder.decode(AidenBotConversationItem.self, from: data)
    }

    /// Time since `now`, as the model reads it.
    private var elapsed: TimeInterval = 0

    private func makeModel() -> AidenSearchModel {
        AidenSearchModel(
            chatInput: { [unowned self] in AidenSearchChatInput(snapshots: snapshots) },
            machines: { [unowned self] in machineList },
            now: { [unowned self] in now.addingTimeInterval(elapsed) },
            clock: clock
        )
    }

    /// Runs the current query to the end: one that asks the machines, so it
    /// waits out the debounce.
    private func runToEnd(_ model: AidenSearchModel) async {
        let run = await startRun(model)
        pastDebounce()
        await run.value
    }

    /// Lets queued main-actor work run until `condition` holds.
    private func settle(
        _ what: String,
        file: StaticString = #filePath,
        line: UInt = #line,
        until condition: () -> Bool
    ) async {
        for _ in 0..<2_000 {
            if condition() { return }
            await Task.yield()
        }
        XCTFail("Never settled: \(what)", file: file, line: line)
    }

    /// Waits for a request to reach the demo responder. URLSession starts it on
    /// its own thread, so main-actor yields can't tell how long that takes.
    private func waitForRequest(
        _ request: String,
        to instanceId: String,
        on responder: AidenDemoResponder,
        file: StaticString = #filePath,
        line: UInt = #line
    ) async throws {
        let deadline = Date().addingTimeInterval(30)
        while Date() < deadline {
            if responder.requests(instanceId: instanceId).contains(request) { return }
            try await Task.sleep(nanoseconds: 10_000_000)
        }
        XCTFail("\(instanceId) was never sent \(request)", file: file, line: line)
    }

    /// Starts a run and waits until it is sleeping through the debounce.
    private func startRun(_ model: AidenSearchModel, sleeping count: Int = 1) async -> Task<Void, Never> {
        let task = Task { await model.run() }
        await settle("debounce sleep") { clock.sleeperCount == count }
        return task
    }

    /// A background revocation of a machine that isn't selected. A view is showing
    /// its data, so the connection stays in the registry, revoked, as the app holds it.
    private func revoke(_ instanceId: String, in coordinator: AidenRemoteCoordinator) async {
        coordinator.setOnScreen(true, view: onScreenView, instanceId: instanceId)
        if let connection = coordinator.hosts.connection(for: instanceId) {
            await coordinator.hostConnectionWasRevokedInBackground(connection)
        }
    }

    private func pastDebounce() {
        clock.advance(by: .milliseconds(300))
    }

    // MARK: Chats

    func testChatSearchIsLocalAndMakesNoRequest() async {
        snapshots = [snapshot("studio", [chat("c1", "Fix the flaky upload test"), chat("c2", "Plan the roadmap")])]
        machineList = [machine("studio", "Studio Mac")]
        let model = makeModel()

        model.query = "flaky"

        XCTAssertEqual(model.chats.map(\.id.objectId), ["c1"])
        XCTAssertEqual(model.chats.first?.id.instanceId, "studio")
        let run = await startRun(model)
        // The chats are there before the debounce, and nothing has asked a machine.
        XCTAssertEqual(model.chats.map(\.id.objectId), ["c1"])
        XCTAssertTrue(desk.asks.isEmpty)
        run.cancel()
        await run.value
        XCTAssertTrue(desk.asks.isEmpty)
    }

    func testChatSearchCoversEveryMachinesLoadedChats() {
        snapshots = [
            snapshot("studio", [chat("c1", "Upload test", minutesAgo: 5)]),
            snapshot("laptop", [chat("c1", "Upload test again", minutesAgo: 1)], online: false),
        ]
        let model = makeModel()

        model.query = "upload"

        // The same chat id on two machines is two rows, newest first.
        XCTAssertEqual(model.chats.map(\.id.instanceId), ["laptop", "studio"])
        XCTAssertEqual(Set(model.chats.map(\.id)).count, 2)
    }

    // MARK: Bots

    func testBotSearchAsksEachCapableMachineOnce() async {
        machineList = [
            machine("studio", "Studio Mac"),
            machine("laptop", "Laptop"),
            machine("mini", "Home Mini", canReadBots: false),
            machine("build", "Build Box", isConnected: false),
        ]
        desk.reply("studio", "scout", [conversation("chat_1", title: "Scout digest")])
        desk.reply("laptop", "scout", [conversation("chat_1", title: "Scout notes", minutesAgo: 20)])
        let model = makeModel()

        model.query = " scout "
        let run = await startRun(model)
        XCTAssertTrue(desk.asks.isEmpty, "A machine was asked before the debounce ended")
        pastDebounce()
        await run.value

        XCTAssertEqual(desk.asks.sorted(), ["laptop: scout", "studio: scout"])
        // The same conversation id on two machines stays two hits.
        XCTAssertEqual(model.bots.map(\.id.instanceId), ["studio", "laptop"])
        XCTAssertEqual(model.bots.map(\.machineName), ["Studio Mac", "Laptop"])
        XCTAssertEqual(model.bots.map(\.title), ["Scout digest", "Scout notes"])
        XCTAssertEqual(model.bots.first?.botID, AidenHostObjectID(instanceId: "studio", deviceId: "phone", objectId: "bot_scout"))
        // A machine that can't read Bots isn't missing anything. One that isn't connected is.
        XCTAssertEqual(model.unsearchedMachines, ["Build Box"])
        XCTAssertFalse(model.isSearchingBots)
    }

    /// A fold builds the Search view again, and its task runs the same query.
    func testTheSameQueryRunAgainKeepsWhatItFoundUntilTheMachinesChange() async {
        machineList = [machine("studio", "Studio Mac"), machine("laptop", "Laptop", isConnected: false)]
        desk.reply("studio", "scout", [conversation("chat_1", title: "Scout digest")])
        desk.reply("laptop", "scout", [conversation("chat_2", title: "Laptop notes", minutesAgo: 30)])
        let model = makeModel()
        model.query = "scout"
        let first = await startRun(model)
        pastDebounce()
        await first.value

        let again = Task { await model.run() }
        for _ in 0..<50 { await Task.yield() }
        let waited = clock.sleeperCount
        pastDebounce()
        await again.value
        XCTAssertEqual(waited, 0, "The same query waited out the debounce again")
        XCTAssertEqual(desk.asks, ["studio: scout"])
        XCTAssertEqual(model.bots.map(\.title), ["Scout digest"])
        XCTAssertEqual(model.unsearchedMachines, ["Laptop"])

        // A machine that connects since is worth asking.
        machineList[1] = machine("laptop", "Laptop")
        let third = await startRun(model)
        pastDebounce()
        await third.value
        XCTAssertEqual(desk.asks.sorted(), ["laptop: scout", "studio: scout", "studio: scout"])
        XCTAssertEqual(model.bots.map(\.title), ["Scout digest", "Laptop notes"])
    }

    func testASearchStoppedPartWayIsAskedAgain() async {
        machineList = [machine("studio", "Studio Mac")]
        desk.hold("studio", "scout", ignoringCancellation: false)
        let model = makeModel()
        model.query = "scout"
        let first = await startRun(model)
        pastDebounce()
        await settle("asked") { desk.asks.count == 1 }
        // The view went away mid-search.
        first.cancel()
        await first.value

        desk.reply("studio", "scout", [conversation("chat_1", title: "Scout digest")])
        let second = await startRun(model)
        pastDebounce()
        await second.value
        XCTAssertEqual(desk.asks, ["studio: scout", "studio: scout"])
        XCTAssertEqual(model.bots.map(\.title), ["Scout digest"])
    }

    /// A machine that didn't answer isn't settled: the same query asks it again,
    /// and what it finds then shows.
    func testTheSameQueryAsksAMachineThatFailedAgain() async {
        machineList = [machine("studio", "Studio Mac"), machine("laptop", "Laptop")]
        desk.reply("studio", "scout", [conversation("chat_1", title: "Scout digest")])
        desk.fail("laptop", "scout")
        let model = makeModel()
        model.query = "scout"
        await runToEnd(model)
        XCTAssertEqual(model.unsearchedMachines, ["Laptop"])

        desk.reply("laptop", "scout", [conversation("chat_2", title: "Laptop notes", minutesAgo: 30)])
        await runToEnd(model)
        XCTAssertEqual(desk.asks.sorted(), ["laptop: scout", "laptop: scout", "studio: scout", "studio: scout"])
        XCTAssertEqual(model.bots.map(\.title), ["Scout digest", "Laptop notes"])
        XCTAssertEqual(model.unsearchedMachines, [])
    }

    /// A fold runs the query again at once and keeps what it found; coming back
    /// to Search later asks again, so a Bot's newer conversations show.
    func testAnAnswerStandsForAFoldButNotForALaterVisit() async {
        machineList = [machine("studio", "Studio Mac")]
        desk.reply("studio", "scout", [conversation("chat_1", title: "Scout digest")])
        let model = makeModel()
        model.query = "scout"
        await runToEnd(model)

        elapsed = 2
        let again = Task { await model.run() }
        for _ in 0..<50 { await Task.yield() }
        XCTAssertEqual(clock.sleeperCount, 0, "A run right after waited to ask again")
        pastDebounce()
        await again.value
        XCTAssertEqual(desk.asks, ["studio: scout"], "A run right after asked again")

        desk.reply("studio", "scout", [
            conversation("chat_3", title: "Scout weekly", minutesAgo: 1),
            conversation("chat_1", title: "Scout digest"),
        ])
        elapsed = 2 + AidenSearchModel.answerLifetime
        await runToEnd(model)
        XCTAssertEqual(desk.asks, ["studio: scout", "studio: scout"])
        // The Bot's newest conversation is the one it shows.
        XCTAssertEqual(model.bots.map(\.title), ["Scout weekly"])
    }

    /// The drawer reopening on an aged answer, or after a machine failed,
    /// keeps the hits on screen with no skeleton while it asks again, and
    /// swaps the newer answer in when it lands.
    func testAskingTheSameQueryAgainKeepsWhatItShowsUntilTheNewAnswerLands() async {
        machineList = [machine("studio", "Studio Mac"), machine("laptop", "Laptop")]
        desk.reply("studio", "scout", [conversation("chat_1", title: "Scout digest")])
        desk.fail("laptop", "scout")
        let model = makeModel()
        model.query = "scout"
        await runToEnd(model)
        XCTAssertEqual(model.bots.map(\.title), ["Scout digest"])

        desk.reply("studio", "scout", [conversation("chat_3", title: "Scout weekly", minutesAgo: 1)])
        desk.reply("laptop", "scout", [conversation("chat_2", title: "Laptop notes", minutesAgo: 30)])
        elapsed = AidenSearchModel.answerLifetime + 1
        let again = await startRun(model)
        XCTAssertEqual(model.bots.map(\.title), ["Scout digest"], "Asking again cleared what was shown")
        XCTAssertFalse(model.isSearchingBots, "Asking again showed the skeleton")
        XCTAssertEqual(desk.asks.count, 2, "Asked before the debounce")
        pastDebounce()
        await again.value
        XCTAssertEqual(model.bots.map(\.title), ["Scout weekly", "Laptop notes"])
        XCTAssertEqual(model.unsearchedMachines, [])

        // A different query starts clean.
        model.query = "deploy"
        let other = await startRun(model, sleeping: 1)
        XCTAssertEqual(model.bots, [])
        XCTAssertTrue(model.isSearchingBots)
        other.cancel()
        await other.value
    }

    /// The drawer closing before any machine answered, then reopening on the
    /// same query, still shows the Bots skeleton, not an empty "No results",
    /// until the answer lands.
    func testASearchStoppedBeforeAnyAnswerShowsTheSkeletonWhenAskedAgain() async {
        machineList = [machine("studio", "Studio Mac")]
        desk.reply("studio", "scout", [conversation("chat_1", title: "Scout digest")])
        let model = makeModel()
        model.query = "scout"
        let first = await startRun(model)
        first.cancel()
        await first.value
        XCTAssertEqual(desk.asks, [], "The stopped run asked anyway")
        // The drawer reopening renders before its task runs the query again.
        XCTAssertTrue(model.isSearchingBots, "A stopped search left the reopened drawer's first frame on No results")

        let again = await startRun(model)
        XCTAssertTrue(model.isSearchingBots, "Asking again after no answer showed no skeleton")
        XCTAssertEqual(model.bots, [])
        pastDebounce()
        await again.value
        XCTAssertFalse(model.isSearchingBots)
        XCTAssertEqual(model.bots.map(\.title), ["Scout digest"])
    }

    /// A search stopped after the debounce, while the machine is still
    /// answering, reads as searching on the reopened drawer's first frame.
    func testASearchStoppedWhileAMachineAnswersStillReadsAsSearching() async {
        machineList = [machine("studio", "Studio Mac")]
        desk.hold("studio", "scout", ignoringCancellation: false)
        let model = makeModel()
        model.query = "scout"
        let first = await startRun(model)
        pastDebounce()
        await settle("asked") { desk.asks == ["studio: scout"] }
        first.cancel()
        await first.value
        XCTAssertTrue(model.isSearchingBots, "A stopped search left the reopened drawer's first frame on No results")
        XCTAssertEqual(model.bots, [])
    }

    /// The first frame after a keystroke, before the view runs the new query,
    /// shows the skeleton: never "No results" for a query that may match, and
    /// never the previous query's hits.
    func testANewQueryReadsAsSearchingUntilItIsRun() async {
        machineList = [machine("studio", "Studio Mac")]
        desk.reply("studio", "scoutx", [])
        desk.reply("studio", "scout", [conversation("chat_1", title: "Scout digest")])
        let model = makeModel()
        model.query = "scoutx"
        await runToEnd(model)
        XCTAssertFalse(model.isSearchingBots)
        XCTAssertEqual(model.bots, [])

        // Widening: "No results" must not flash before "scout" is asked.
        model.query = "scout"
        XCTAssertTrue(model.isSearchingBots, "The new query's first frame read as No results")
        await runToEnd(model)
        XCTAssertFalse(model.isSearchingBots)
        XCTAssertEqual(model.bots.map(\.title), ["Scout digest"])

        // Narrowing: the old hit must not show as a result for "scoutq".
        model.query = "scoutq"
        XCTAssertEqual(model.bots, [], "The old query's hits showed under the new one")
        XCTAssertTrue(model.isSearchingBots)
    }

    /// With no machine that can be asked, a new query has nothing to wait for.
    func testANewQueryWithNoMachineToAskIsNotSearching() {
        machineList = [machine("studio", "Studio Mac", isConnected: false)]
        let model = makeModel()
        model.query = "scout"
        XCTAssertFalse(model.isSearchingBots)
    }

    /// A query typed while no machine could be asked, asked again once one
    /// connects, shows the Bots skeleton until that machine answers, not an
    /// empty "No results".
    func testAQueryFirstAskedWithNoMachineShowsTheSkeletonOnceOneConnects() async {
        machineList = [machine("studio", "Studio Mac", isConnected: false)]
        desk.reply("studio", "scout", [conversation("chat_1", title: "Scout digest")])
        let model = makeModel()
        model.query = "scout"
        await model.run()
        XCTAssertFalse(model.isSearchingBots)
        XCTAssertEqual(desk.asks, [])

        machineList = [machine("studio", "Studio Mac")]
        let again = await startRun(model)
        XCTAssertTrue(model.isSearchingBots, "The machine that connected showed no skeleton")
        XCTAssertEqual(model.bots, [])
        pastDebounce()
        await again.value
        XCTAssertFalse(model.isSearchingBots)
        XCTAssertEqual(model.bots.map(\.title), ["Scout digest"])
    }

    /// A search stopped after one machine answered keeps that machine's hits
    /// when asked again, with the skeleton up until the other one answers.
    func testASearchStoppedAfterAPartialAnswerKeepsTheSkeletonForTheRest() async {
        machineList = [machine("studio", "Studio Mac"), machine("laptop", "Laptop")]
        desk.reply("studio", "scout", [conversation("chat_1", title: "Scout digest")])
        desk.hold("laptop", "scout", ignoringCancellation: false)
        let model = makeModel()
        model.query = "scout"
        let first = await startRun(model)
        pastDebounce()
        await settle("the first machine's answer") { model.bots.count == 1 }
        first.cancel()
        await first.value

        desk.reply("laptop", "scout", [conversation("chat_2", title: "Laptop notes", minutesAgo: 30)])
        let again = await startRun(model)
        XCTAssertTrue(model.isSearchingBots, "The machine that never answered showed no skeleton")
        XCTAssertEqual(model.bots.map(\.title), ["Scout digest"], "The answer already shown went away")
        pastDebounce()
        await again.value
        XCTAssertFalse(model.isSearchingBots)
        XCTAssertEqual(model.bots.map(\.title), ["Scout digest", "Laptop notes"])
    }

    /// Asking the same query again drops what a machine that can no longer be
    /// asked had found, rather than keeping hits that open on nothing.
    func testAskingAgainDropsHitsFromAMachineThatCanNoLongerBeAsked() async {
        machineList = [machine("studio", "Studio Mac"), machine("laptop", "Laptop")]
        desk.reply("studio", "scout", [conversation("chat_1", title: "Scout digest")])
        desk.reply("laptop", "scout", [conversation("chat_2", title: "Laptop notes", minutesAgo: 30)])
        let model = makeModel()
        model.query = "scout"
        await runToEnd(model)
        XCTAssertEqual(model.bots.map(\.title), ["Scout digest", "Laptop notes"])

        machineList = [machine("studio", "Studio Mac"), machine("laptop", "Laptop", isConnected: false)]
        elapsed = AidenSearchModel.answerLifetime + 1
        let again = await startRun(model)
        XCTAssertEqual(model.bots.map(\.title), ["Scout digest"], "The unreachable machine's hits stayed")
        XCTAssertFalse(model.isSearchingBots, "Asking again showed the skeleton over kept hits")
        pastDebounce()
        await again.value
        XCTAssertEqual(model.bots.map(\.title), ["Scout digest"])
    }

    /// A machine that answered once and then fails keeps its hits on screen,
    /// and is named as one that couldn't be searched.
    func testAMachineThatFailsWhenAskedAgainKeepsItsHitsAndIsNamed() async {
        machineList = [machine("studio", "Studio Mac")]
        desk.reply("studio", "scout", [conversation("chat_1", title: "Scout digest")])
        let model = makeModel()
        model.query = "scout"
        await runToEnd(model)

        desk.fail("studio", "scout")
        elapsed = AidenSearchModel.answerLifetime + 1
        await runToEnd(model)
        XCTAssertEqual(model.bots.map(\.title), ["Scout digest"])
        XCTAssertEqual(model.unsearchedMachines, ["Studio Mac"])
        XCTAssertFalse(model.isSearchingBots)
    }

    /// Stopped while it asks again, a search every machine had answered still
    /// has something to show for each, so it doesn't go back to the skeleton.
    func testASettledSearchStoppedWhileAskingAgainStaysSettled() async {
        machineList = [machine("studio", "Studio Mac")]
        desk.reply("studio", "scout", [conversation("chat_1", title: "Scout digest")])
        let model = makeModel()
        model.query = "scout"
        await runToEnd(model)

        elapsed = AidenSearchModel.answerLifetime + 1
        let again = await startRun(model)
        again.cancel()
        await again.value
        XCTAssertFalse(model.isSearchingBots)
        XCTAssertEqual(model.bots.map(\.title), ["Scout digest"])

        // It was never answered, so the next run asks without waiting for expiry.
        await runToEnd(model)
        XCTAssertEqual(desk.asks, ["studio: scout", "studio: scout"])
    }

    /// The last machine going away during the debounce leaves nothing to wait
    /// for, and one that connects after that is asked at once.
    func testEveryMachineLeavingDuringTheDebounceSettlesTheSearch() async {
        machineList = [machine("studio", "Studio Mac")]
        desk.reply("studio", "scout", [conversation("chat_1", title: "Scout digest")])
        let model = makeModel()
        model.query = "scout"
        let run = await startRun(model)
        machineList = [machine("studio", "Studio Mac", isConnected: false)]
        pastDebounce()
        await run.value
        XCTAssertEqual(desk.asks, [])
        XCTAssertEqual(model.unsearchedMachines, ["Studio Mac"])

        machineList = [machine("studio", "Studio Mac")]
        XCTAssertFalse(model.isSearchingBots)
        await runToEnd(model)
        XCTAssertEqual(desk.asks, ["studio: scout"])
        XCTAssertEqual(model.bots.map(\.title), ["Scout digest"])
        XCTAssertEqual(model.unsearchedMachines, [])
    }

    /// An answer that lands though its run was cancelled still shows; the
    /// search stays unsettled, because another machine's may have been lost.
    func testAnAnswerThatOutlivesACancelledRunStillShows() async {
        machineList = [machine("studio", "Studio Mac")]
        desk.hold("studio", "scout", ignoringCancellation: true)
        let model = makeModel()
        model.query = "scout"
        let run = await startRun(model)
        pastDebounce()
        await settle("asked") { desk.asks.count == 1 }
        run.cancel()
        desk.release("studio", "scout", [conversation("chat_1", title: "Scout digest")])
        await run.value
        XCTAssertEqual(model.bots.map(\.title), ["Scout digest"])
        XCTAssertTrue(model.isSearchingBots)
    }

    /// Bookkeeping and an unchanged answer redraw nothing.
    func testAnAnswerThatStandsRedrawsNothing() async {
        machineList = [machine("studio", "Studio Mac")]
        desk.reply("studio", "scout", [conversation("chat_1", title: "Scout digest")])
        let model = makeModel()
        model.query = "scout"
        await runToEnd(model)

        let redraws = RedrawCount()
        withObservationTracking {
            _ = (model.bots, model.unsearchedMachines, model.isSearchingBots)
        } onChange: { redraws.value += 1 }
        await model.run()
        XCTAssertEqual(redraws.value, 0)
    }

    func testTheDebounceWaitsForTheLastKeystroke() async {
        machineList = [machine("studio", "Studio Mac")]
        let model = makeModel()

        model.query = "sc"
        let first = await startRun(model)
        clock.advance(by: .milliseconds(299))
        XCTAssertTrue(desk.asks.isEmpty)
        model.query = "scout"
        first.cancel()
        let second = await startRun(model)
        clock.advance(by: .milliseconds(299))
        XCTAssertTrue(desk.asks.isEmpty)
        clock.advance(by: .milliseconds(1))
        await second.value
        await first.value

        XCTAssertEqual(desk.asks, ["studio: scout"])
    }

    func testAnOlderQuerysLateReplyIsDropped() async {
        machineList = [machine("studio", "Studio Mac")]
        desk.hold("studio", "old", ignoringCancellation: true)
        desk.reply("studio", "new", [conversation("chat_new", title: "New answer")])
        let model = makeModel()

        model.query = "old"
        let older = await startRun(model)
        pastDebounce()
        await settle("old query asked") { desk.asks == ["studio: old"] }

        model.query = "new"
        let newer = await startRun(model)
        pastDebounce()
        await newer.value
        XCTAssertEqual(model.bots.map(\.title), ["New answer"])

        // The old query's machine answers last.
        desk.release("studio", "old", [conversation("chat_old", title: "Old answer")])
        await older.value

        XCTAssertEqual(model.bots.map(\.title), ["New answer"])
        XCTAssertFalse(model.isSearchingBots)
        XCTAssertTrue(model.unsearchedMachines.isEmpty)
    }

    func testANewQueryCancelsTheOldRequest() async {
        machineList = [machine("studio", "Studio Mac")]
        desk.hold("studio", "old", ignoringCancellation: false)
        let model = makeModel()

        model.query = "old"
        let older = await startRun(model)
        pastDebounce()
        await settle("old query asked") { desk.asks == ["studio: old"] }

        model.query = "new"
        let newer = await startRun(model)
        await settle("old request cancelled") { desk.cancelled == ["studio: old"] }
        newer.cancel()
        await newer.value
        await older.value

        // Cancelling isn't a failure to report.
        XCTAssertTrue(model.unsearchedMachines.isEmpty)
    }

    func testOneMachineFailingLeavesTheOthersResults() async {
        machineList = [
            machine("studio", "Studio Mac"),
            machine("laptop", "Laptop"),
            machine("mini", "Home Mini"),
        ]
        desk.reply("studio", "scout", [conversation("chat_1", title: "Scout digest")])
        desk.fail("laptop", "scout")
        desk.reply("mini", "scout", [conversation("chat_2", title: "Scout on the mini", minutesAgo: 30)])
        let model = makeModel()

        model.query = "scout"
        let run = await startRun(model)
        pastDebounce()
        await run.value

        XCTAssertEqual(model.bots.map(\.title), ["Scout digest", "Scout on the mini"])
        XCTAssertEqual(model.unsearchedMachines, ["Laptop"])
        XCTAssertFalse(model.isSearchingBots)
        // Each machine was still asked once.
        XCTAssertEqual(desk.asks.count, 3)
    }

    func testResultsFromOneMachineShowWhileAnotherIsStillAnswering() async {
        machineList = [machine("studio", "Studio Mac"), machine("laptop", "Laptop")]
        desk.reply("studio", "scout", [conversation("chat_1", title: "Scout digest")])
        desk.hold("laptop", "scout", ignoringCancellation: false)
        let model = makeModel()

        model.query = "scout"
        let run = await startRun(model)
        pastDebounce()
        await settle("studio's hit shows") { model.bots.map(\.title) == ["Scout digest"] }

        XCTAssertTrue(model.isSearchingBots)
        desk.release("laptop", "scout", [conversation("chat_2", title: "Laptop notes", minutesAgo: 60)])
        await run.value
        XCTAssertEqual(model.bots.map(\.title), ["Scout digest", "Laptop notes"])
        XCTAssertFalse(model.isSearchingBots)
    }

    func testABotSearchOnlyAsksAboutTheFirstTwoHundredCharacters() async {
        machineList = [machine("studio", "Studio Mac")]
        let model = makeModel()

        model.query = String(repeating: "é", count: 260)
        let run = await startRun(model)
        pastDebounce()
        await run.value

        XCTAssertEqual(desk.asks, ["studio: " + String(repeating: "é", count: 200)])
        XCTAssertTrue(model.unsearchedMachines.isEmpty)
    }

    // MARK: Empty query

    func testAnEmptyQueryClearsResults() async {
        snapshots = [snapshot("studio", [chat("c1", "Scout plan")])]
        machineList = [machine("studio", "Studio Mac"), machine("build", "Build Box", isConnected: false)]
        desk.reply("studio", "scout", [conversation("chat_1", title: "Scout digest")])
        let model = makeModel()
        model.query = "scout"
        let run = await startRun(model)
        pastDebounce()
        await run.value
        XCTAssertEqual(model.chats.count, 1)
        XCTAssertEqual(model.bots.count, 1)
        XCTAssertEqual(model.unsearchedMachines, ["Build Box"])

        model.query = "   "
        await model.run()

        XCTAssertTrue(model.chats.isEmpty)
        XCTAssertTrue(model.bots.isEmpty)
        XCTAssertTrue(model.unsearchedMachines.isEmpty)
        XCTAssertFalse(model.isSearchingBots)
        XCTAssertEqual(desk.asks, ["studio: scout"], "Clearing asked a machine")
    }

    func testClearingTheQueryDropsAReplyStillOnItsWay() async {
        machineList = [machine("studio", "Studio Mac")]
        desk.hold("studio", "scout", ignoringCancellation: true)
        let model = makeModel()
        model.query = "scout"
        let run = await startRun(model)
        pastDebounce()
        await settle("asked") { desk.asks.count == 1 }

        model.query = ""
        await model.run()
        desk.release("studio", "scout", [conversation("chat_1", title: "Scout digest")])
        await run.value

        XCTAssertTrue(model.bots.isEmpty)
        XCTAssertFalse(model.isSearchingBots)
    }

    // MARK: Opening

    func testAResultOpensOnItsOwnMachine() async throws {
        snapshots = [snapshot("laptop", [chat("c1", "Upload test")])]
        machineList = [machine("laptop", "Laptop")]
        desk.reply("laptop", "upload", [conversation("chat_9", bot: "bot_scout", title: "Upload digest")])
        let model = makeModel()
        model.query = "upload"
        let run = await startRun(model)
        pastDebounce()
        await run.value

        let laptop = { (objectId: String) in AidenHostObjectID(instanceId: "laptop", deviceId: "phone", objectId: objectId) }
        XCTAssertEqual(model.chats.first?.route, .chat(laptop("c1")))
        XCTAssertEqual(model.bots.first?.route, .bot(laptop("bot_scout")))

        let navigation = AidenAppNavigation()
        navigation.tab = .inbox
        navigation.open(try XCTUnwrap(model.chats.first).route)
        XCTAssertEqual(navigation.tab, .chats)
        XCTAssertEqual(navigation.chatsPath, [.chat(laptop("c1"))])
        navigation.tab = .workspaces
        navigation.open(try XCTUnwrap(model.bots.first).route)
        XCTAssertEqual(navigation.tab, .bots)
        XCTAssertEqual(navigation.botsPath, [.bot(laptop("bot_scout"))])
    }

    // MARK: Real machines

    /// Real clients over the demo machines, so each request is one the contract has.
    private func demoMachines(
        capable: Set<String> = ["studio", "laptop", "mini"],
        offline: Set<String> = []
    ) async throws -> (AidenRemoteCoordinator, AidenDemoResponder) {
        preferences = AidenMachinePreferencesStore(defaults: AidenDemoHosts.isolatedDefaults())
        let responder = AidenDemoResponder()
        let installations = ["studio", "laptop", "mini"].map { id -> AidenInstallation in
            var installation = AidenDemoHosts.installation(instanceId: id, name: id.capitalized)
            if !capable.contains(id) {
                installation.deviceCapabilities.removeAll { $0 == .botRead || $0 == .botWrite }
            }
            return installation
        }
        let coordinator = AidenDemoHosts.coordinator(installations: installations, responder: responder)
        for id in ["studio", "laptop", "mini"] {
            responder.reply(instanceId: id, path: "/bot-conversations", status: 200, json: Data(
                #"{"conversations":[{"chatId":"chat_\#(id)","botId":"bot_scout","title":"Scout on \#(id)","activityState":"idle","canRespondToApproval":false,"createdAt":"2026-11-05T09:00:00.000Z","updatedAt":"2026-11-05T09:00:00.000Z","revision":"r1"}]}"#.utf8
            ))
        }
        for id in offline { responder.fail(instanceId: id, path: "*", code: .notConnectedToInternet) }
        await coordinator.start()
        // Only the selected machine connects on start. The rest connect as the app's scheduler does.
        for connection in coordinator.hosts.ordered where connection.instanceId != "studio" {
            await connection.connect()
        }
        return (coordinator, responder)
    }

    func testTheRealSourceReadsEachMachinesOwnCapabilityAndConnection() async throws {
        let (coordinator, _) = try await demoMachines(capable: ["studio", "mini"], offline: ["mini"])

        let machines = AidenSearchMachine.machines(in: coordinator, preferences: preferences)

        XCTAssertEqual(machines.map(\.instanceId), ["studio", "laptop", "mini"])
        XCTAssertEqual(machines.map(\.name), ["Studio", "Laptop", "Mini"])
        // Studio is the selected machine, yet each of the others is judged on its own.
        XCTAssertEqual(machines.map(\.canReadBots), [true, false, true])
        XCTAssertEqual(machines.map(\.isConnected), [true, true, false])
    }

    func testSearchingRealMachinesAsksOnlyConnectedCapableOnesAndLeavesTheSelectionAlone() async throws {
        let (coordinator, responder) = try await demoMachines(capable: ["studio", "mini"], offline: ["mini"])
        // Mini's failed connect asks for the server and its workspaces at once.
        // The workspaces request is dropped when the server request fails, and
        // can reach the machine after the connect returns, so a retry is counted
        // by the server request every connect awaits first.
        let connects = { (id: String) in responder.requests(instanceId: id).filter { $0 == "GET /server" }.count }
        let before = (laptop: responder.requests(instanceId: "laptop").count, mini: connects("mini"))
        let model = realModel(coordinator)

        // A slash and a space must travel as a query, never as part of the path.
        model.query = "a/b ../c"
        let run = await startRun(model)
        pastDebounce()
        await run.value

        let asked = { (id: String) in
            responder.requests(instanceId: id).filter { $0.contains("bot-conversations") }
        }
        XCTAssertEqual(asked("studio"), ["GET /bot-conversations"])
        XCTAssertEqual(asked("laptop"), [], "A machine without Bot access was asked")
        XCTAssertEqual(asked("mini"), [], "A machine that isn't connected was asked")
        XCTAssertEqual(responder.requests(instanceId: "laptop").count, before.laptop, "Searching reached a machine it had no reason to")
        XCTAssertEqual(connects("mini"), before.mini, "Searching retried a machine that isn't connected")
        XCTAssertEqual(model.bots.map(\.title), ["Scout on studio"])
        XCTAssertEqual(model.unsearchedMachines, ["Mini"])
        XCTAssertEqual(coordinator.defaultInstanceId, "studio")
    }

    func testARealMachineThatErrorsIsNamedAndTheRestStay() async throws {
        let (coordinator, responder) = try await demoMachines()
        responder.reply(instanceId: "laptop", path: "/bot-conversations", status: 500, json: Data("{}".utf8))
        let model = realModel(coordinator)

        model.query = "scout"
        let run = await startRun(model)
        pastDebounce()
        await run.value

        XCTAssertEqual(Set(model.bots.map(\.title)), ["Scout on studio", "Scout on mini"])
        XCTAssertEqual(model.unsearchedMachines, ["Laptop"])
        XCTAssertNil(coordinator.presentedError)
        XCTAssertEqual(coordinator.connectionState, .connected)
    }

    /// A machine whose certificate no longer matches its pin is refused as a
    /// cancelled request. The person stopped nothing, so it wasn't searched.
    func testAMachineWhoseCertificateIsRefusedIsNamedAndAskedAgain() async throws {
        let (coordinator, responder) = try await demoMachines()
        responder.fail(instanceId: "laptop", path: "/bot-conversations", code: .cancelled)
        let model = realModel(coordinator)

        model.query = "scout"
        await runToEnd(model)
        XCTAssertEqual(Set(model.bots.map(\.title)), ["Scout on studio", "Scout on mini"])
        XCTAssertEqual(model.unsearchedMachines, ["Laptop"])
        XCTAssertFalse(model.isSearchingBots)

        // Nothing stands for a search that missed a machine.
        let again = Task { await model.run() }
        for _ in 0..<50 { await Task.yield() }
        XCTAssertEqual(clock.sleeperCount, 1, "The same query wasn't asked again")
        again.cancel()
        await again.value
    }

    // MARK: Hidden and revoked machines

    func testHitsFromAMachineThatLeavesTheListAreDropped() async {
        machineList = [machine("studio", "Studio Mac"), machine("laptop", "Laptop")]
        desk.reply("studio", "scout", [conversation("chat_1", title: "Scout digest")])
        desk.reply("laptop", "scout", [conversation("chat_2", title: "Scout notes", minutesAgo: 20)])
        let model = makeModel()
        model.query = "scout"
        let run = await startRun(model)
        pastDebounce()
        await run.value
        XCTAssertEqual(model.bots.map(\.title), ["Scout digest", "Scout notes"])

        // Hidden or forgotten: the machine is no longer one the person searches.
        machineList = [machine("studio", "Studio Mac")]

        XCTAssertEqual(model.bots.map(\.title), ["Scout digest"])
    }

    func testHitsFromAMachineRevokedAfterTheyLandedAreDropped() async {
        machineList = [machine("studio", "Studio Mac"), machine("laptop", "Laptop")]
        desk.reply("studio", "scout", [conversation("chat_1", title: "Scout digest")])
        desk.reply("laptop", "scout", [conversation("chat_2", title: "Scout notes", minutesAgo: 20)])
        let model = makeModel()
        model.query = "scout"
        let run = await startRun(model)
        pastDebounce()
        await run.value

        machineList = [machine("studio", "Studio Mac"), machine("laptop", "Laptop", isConnected: false, isBlocked: true)]

        XCTAssertEqual(model.bots.map(\.title), ["Scout digest"])
        XCTAssertTrue(model.unsearchedMachines.isEmpty, "A revoked machine was named")
    }

    func testARevokedMachineIsNotNamedAsOneThatCouldNotBeSearched() async {
        machineList = [
            machine("studio", "Studio Mac"),
            machine("laptop", "Laptop", isConnected: false, isBlocked: true),
            machine("build", "Build Box", isConnected: false),
        ]
        let model = makeModel()

        model.query = "scout"
        let run = await startRun(model)
        pastDebounce()
        await run.value

        XCTAssertEqual(model.unsearchedMachines, ["Build Box"])
        XCTAssertEqual(desk.asks, ["studio: scout"])
    }

    func testTheQueryIsTrimmedForTheTaskThatRunsIt() {
        let model = makeModel()
        model.query = "  scout \n"
        XCTAssertEqual(model.trimmedQuery, "scout")
    }

    func testChatDetailsAreReadOnceForEveryRow() {
        snapshots = [
            snapshot("studio", [chat("c1", "Upload test")]),
            snapshot("laptop", [chat("c1", "Upload again")], online: false),
        ]
        machineList = [machine("studio", "Studio Mac"), machine("laptop", "Laptop")]
        let model = makeModel()
        model.query = "upload"

        let details = model.chatDetails()

        XCTAssertEqual(model.chats.map { details.machineName(for: $0) }, ["Laptop", "Studio Mac"])
        XCTAssertEqual(model.chats.map { details.workspaceName(for: $0) }, ["Project", "Project"])
    }

    func testTheRealSourceLeavesOutAHiddenMachine() async throws {
        let (coordinator, responder) = try await demoMachines(offline: ["mini"])
        preferences.update("laptop") { $0.isHidden = true }
        preferences.update("mini") { $0.isHidden = true }
        let model = realModel(coordinator)

        XCTAssertEqual(AidenSearchMachine.machines(in: coordinator, preferences: preferences).map(\.instanceId), ["studio"])
        model.query = "scout"
        let run = await startRun(model)
        pastDebounce()
        await run.value

        XCTAssertEqual(model.bots.map(\.title), ["Scout on studio"])
        XCTAssertTrue(model.unsearchedMachines.isEmpty, "A hidden machine was named")
        XCTAssertEqual(responder.requests(instanceId: "laptop").filter { $0.contains("bot-conversations") }, [])
    }

    func testARealMachineHiddenAfterItsHitsLandedLosesThem() async throws {
        let (coordinator, _) = try await demoMachines()
        let model = realModel(coordinator)
        model.query = "scout"
        let run = await startRun(model)
        pastDebounce()
        await run.value
        XCTAssertEqual(Set(model.bots.map(\.title)), ["Scout on studio", "Scout on laptop", "Scout on mini"])

        preferences.update("laptop") { $0.isHidden = true }

        XCTAssertEqual(Set(model.bots.map(\.title)), ["Scout on studio", "Scout on mini"])
    }

    func testARealMachineRevokedAfterItsHitsLandedLosesThem() async throws {
        let (coordinator, _) = try await demoMachines()
        let model = realModel(coordinator)
        model.query = "scout"
        let run = await startRun(model)
        pastDebounce()
        await run.value
        XCTAssertEqual(model.bots.count, 3)

        await revoke("laptop", in: coordinator)

        XCTAssertEqual(Set(model.bots.map(\.title)), ["Scout on studio", "Scout on mini"])
        XCTAssertFalse(model.unsearchedMachines.contains("Laptop"))
    }

    func testARealMachineRevokedWhileItsRequestIsOutIsDropped() async throws {
        let (coordinator, responder) = try await demoMachines()
        let release = responder.hold(instanceId: "laptop", path: "/bot-conversations")
        let model = realModel(coordinator)
        model.query = "scout"
        let run = await startRun(model)
        pastDebounce()
        try await waitForRequest("GET /bot-conversations", to: "laptop", on: responder)

        await revoke("laptop", in: coordinator)
        release()
        await run.value

        XCTAssertEqual(Set(model.bots.map(\.title)), ["Scout on studio", "Scout on mini"])
        XCTAssertFalse(model.unsearchedMachines.contains("Laptop"), "A revoked machine was named")
        XCTAssertFalse(model.isSearchingBots)
    }

    func testABotSearchAsksForUpToFiftyConversations() async throws {
        let (coordinator, responder) = try await demoMachines()
        let seen = AidenQueryItemsBox()
        responder.reply(instanceId: "studio", path: "/bot-conversations", status: 200) { url in
            seen.record(url)
            return Data(#"{"conversations":[]}"#.utf8)
        }
        let model = realModel(coordinator)

        model.query = "scout"
        let run = await startRun(model)
        pastDebounce()
        await run.value

        XCTAssertEqual(seen.value("limit"), "50")
        XCTAssertEqual(seen.value("query"), "scout")
    }

    func testASelectedMachineThatNeedsPairingLosesItsHitsAndIsNotNamed() async throws {
        let (coordinator, _) = try await demoMachines()
        let model = realModel(coordinator)
        model.query = "scout"
        let run = await startRun(model)
        pastDebounce()
        await run.value
        XCTAssertEqual(Set(model.bots.map(\.title)), ["Scout on studio", "Scout on laptop", "Scout on mini"])
        XCTAssertEqual(coordinator.defaultInstanceId, "studio")

        // A selected machine with no credential to use ends here, without being revoked.
        let studio = try XCTUnwrap(coordinator.hosts.connection(for: "studio"))
        studio.adopt(connectionState: .needsPairing)

        XCTAssertFalse(studio.isRevoked)
        XCTAssertFalse(model.bots.contains { $0.id.instanceId == "studio" })
        XCTAssertFalse(model.unsearchedMachines.contains("Studio"))
    }

    // MARK: From the Inbox store

    func testTheChatInputIsBuiltFromTheInboxStoreAndKeepsItsHiddenMachines() async throws {
        let (coordinator, _) = try await demoMachines()
        let root = FileManager.default.temporaryDirectory
            .appending(path: "AidenSearchModelTests-\(UUID().uuidString)", directoryHint: .isDirectory)
        addTeardownBlock { try? FileManager.default.removeItem(at: root) }
        let cache = AidenChatCache(root: root)
        for id in ["studio", "laptop"] {
            let decoded = try AidenRemoteJSONDecoder.decode(AidenChatSummaryPage.self, from: Data(
                #"{"summaries":[{"id":"c_\#(id)","workspaceId":"workspace_app","title":"Upload test on \#(id)","titlePending":false,"createdAt":"2026-11-05T09:00:00.000Z","updatedAt":"2026-11-05T09:00:00.000Z","revision":"rev_\#(String(format: "%043d", 1))","activity":"idle","rowState":"idle","unread":false,"inboxBucket":"earlier","inboxSortAt":"2026-11-05T09:00:00.000Z"}]}"#.utf8
            ))
            _ = try await cache.saveChatSummaries(
                AidenChatCache.SummarySnapshot(summaries: decoded.summaries, nextCursor: nil),
                instanceId: id,
                writeToken: cache.reserveSummaryWrite(instanceId: id)
            )
            _ = await cache.saveWorkspaces(
                [try AidenRemoteJSONDecoder.decode(AidenWorkspace.self, from: Data(
                    #"{"id":"workspace_app","name":"Saved name","permission":"ask","memoryEnabled":true,"hasFolder":true,"isManagedWorktree":false,"createdAt":"2026-11-05T09:00:00.000Z","updatedAt":"2026-11-05T09:00:00.000Z","revision":"workspace_revision_7"}"#.utf8
                ))],
                instanceId: id,
                writeToken: cache.reserveChatWrite()
            )
        }
        let store = AidenUnifiedInboxStore(hosts: coordinator.hosts, preferences: preferences, cache: cache, clock: clock)
        await settle("saved chats reach the store") {
            store.snapshots["studio"]?.chats.isEmpty == false && store.snapshots["laptop"]?.chats.isEmpty == false
        }
        let model = AidenSearchModel(
            chatInput: { AidenSearchChatInput(store: store) },
            machines: { AidenSearchMachine.machines(in: coordinator, preferences: self.preferences) },
            clock: clock
        )
        model.query = "upload"
        XCTAssertEqual(Set(model.chats.map(\.id.instanceId)), ["studio", "laptop"])

        preferences.update("laptop") { $0.isHidden = true }
        await settle("the store sees the hidden machine") { store.hiddenMachines == ["laptop"] }

        XCTAssertEqual(AidenSearchChatInput(store: store).hiddenMachines, ["laptop"])
        XCTAssertEqual(model.chats.map(\.id.instanceId), ["studio"])
    }
}

final class AidenBotSearchMachineTests: XCTestCase {
    private typealias Machine = AidenBotSearchMachine

    private let start = Date(timeIntervalSince1970: 1_787_100_000)
    private let both = Machine.Reach(askable: ["studio", "laptop"], skipped: ["mini"])
    private let hit = AidenSearchBotHit(
        id: AidenHostObjectID(instanceId: "studio", deviceId: "phone", objectId: "chat_1"),
        botID: AidenHostObjectID(instanceId: "studio", deviceId: "phone", objectId: "bot_scout"),
        machineName: "Studio Mac", title: "Scout digest", preview: nil,
        updatedAt: Date(timeIntervalSince1970: 1_787_099_000)
    )

    override func setUp() {
        super.setUp()
        _ = AidenMachineTrace.take(from: Machine.self)
    }

    /// Sends the events in order and returns the last one's effects.
    @discardableResult
    private func send(_ events: Machine.Event..., to machine: inout Machine) -> [Machine.Effect] {
        events.reduce([]) { _, event in machine.handle(event) }
    }

    private func search(_ query: String = "scout", _ reach: Machine.Reach? = nil, after seconds: TimeInterval = 0) -> Machine.Event {
        .search(query: query, reach: reach ?? both, at: start.addingTimeInterval(seconds))
    }

    private func machine(after events: Machine.Event...) -> Machine {
        var machine = Machine()
        events.forEach { _ = machine.handle($0) }
        return machine
    }

    /// Each state that holds a run, with the run's id 1.
    private var states: [(name: String, machine: Machine)] {
        [
            ("debouncing", machine(after: search())),
            ("asking", machine(after: search(), .debounceElapsed(1, both))),
            ("stopped", machine(after: search(), .debounceElapsed(1, both), .cancelled(1))),
            ("settled", machine(after: search(), .debounceElapsed(1, both), .everyMachineSettled(1, at: start))),
        ]
    }

    private func results(of id: Machine.RunID) -> [(name: String, event: Machine.Event)] {
        [
            ("debounceElapsed", .debounceElapsed(id, both)),
            ("answered", .answered(id, machine: "studio", [hit])),
            ("failed", .failed(id, machine: "studio")),
            ("everyMachineSettled", .everyMachineSettled(id, at: start)),
            ("cancelled", .cancelled(id)),
        ]
    }

    func testAnotherRunsResultChangesNothingInAnyState() {
        for (name, start) in states + [("idle", Machine())] {
            for (event, result) in results(of: 99) {
                var machine = start
                XCTAssertEqual(machine.handle(result), [], "\(name) + \(event)")
                XCTAssertEqual(machine, start, "\(name) + \(event)")
            }
        }
        XCTAssertEqual(AidenMachineTrace.take(from: Machine.self), [])
    }

    func testAResultTheStateDoesNotAllowIsRecordedAndChangesNothing() {
        let allowed: [String: Set<String>] = [
            "debouncing": ["debounceElapsed", "cancelled"],
            "asking": ["answered", "failed", "everyMachineSettled", "cancelled"],
            "settled": [],
        ]
        for (name, start) in states where name != "stopped" {
            for (event, result) in results(of: 1) where allowed[name]?.contains(event) == false {
                var machine = start
                XCTAssertEqual(machine.handle(result), [], "\(name) + \(event)")
                XCTAssertEqual(machine, start, "\(name) + \(event)")
                XCTAssertEqual(
                    AidenMachineTrace.take(from: Machine.self),
                    [.init(machine: "AidenBotSearchMachine", state: name, event: event)]
                )
            }
        }
    }

    func testAStoppedRunsLateResultsAreDroppedQuietly() throws {
        let stopped = try XCTUnwrap(states.first { $0.name == "stopped" }).machine
        for (event, result) in results(of: 1) {
            var machine = stopped
            XCTAssertEqual(machine.handle(result), [], event)
            XCTAssertEqual(machine, stopped, event)
        }
        XCTAssertEqual(AidenMachineTrace.take(from: Machine.self), [])
    }

    func testASearchReplacesWhateverWasGoingOn() {
        var idle = Machine()
        XCTAssertEqual(idle.handle(search()), [.startWork(1)])
        for (name, start) in states {
            let isWorking = name == "debouncing" || name == "asking"
            var other = start
            XCTAssertEqual(other.handle(search("deploy")), (isWorking ? [.cancelWork] : []) + [.startWork(2)], name)
            guard case .debouncing(let run) = other.state else { return XCTFail(name) }
            XCTAssertEqual(run.replies, [:], name)

            var blank = start
            XCTAssertEqual(blank.handle(search("")), isWorking ? [.cancelWork] : [], name)
            XCTAssertEqual(blank.state, .idle, name)

            var nobody = start
            XCTAssertEqual(nobody.handle(search("deploy", .init())), isWorking ? [.cancelWork] : [], name)
            XCTAssertTrue(nobody.isSettled, name)
        }
    }

    func testLeavingBotsStopsOnlyARunThatIsWorking() {
        for (name, start) in states + [("idle", Machine())] {
            var machine = start
            let effects = machine.handle(.leftBots)
            if name == "debouncing" || name == "asking" {
                XCTAssertEqual(effects, [.cancelWork], name)
                XCTAssertEqual(machine.run, start.run, name)
                guard case .stopped = machine.state else { return XCTFail(name) }
            } else {
                XCTAssertEqual(effects, [], name)
                XCTAssertEqual(machine, start, name)
            }
        }
        XCTAssertEqual(AidenMachineTrace.take(from: Machine.self), [])
    }

    func testAnAnswerStandsOnlyForTheSameQueryMachinesAndTime() throws {
        let settled = try XCTUnwrap(states.first { $0.name == "settled" }).machine
        var same = settled
        XCTAssertEqual(same.handle(search(after: Machine.answerLifetime - 1)), [])
        XCTAssertEqual(same, settled)

        for event in [
            search(after: Machine.answerLifetime),
            search("scouts"),
            search("scout", .init(askable: ["studio"])),
        ] {
            var machine = settled
            XCTAssertEqual(machine.handle(event), [.startWork(2)])
        }
    }

    func testAFailedMachineLeavesNoStandingAnswerAndKeepsItsHits() {
        var machine = machine(after: search(), .debounceElapsed(1, both))
        send(.answered(1, machine: "studio", [hit]), .answered(1, machine: "laptop", []), .everyMachineSettled(1, at: start), to: &machine)
        send(search(after: Machine.answerLifetime), .debounceElapsed(2, both), to: &machine)
        XCTAssertTrue(machine.isSettled, "A run with something to show for each machine went back to waiting")
        send(.failed(2, machine: "studio"), .everyMachineSettled(2, at: start), to: &machine)
        XCTAssertEqual(machine.run?.replies["studio"], .init(hits: [hit], failed: true))
        guard case .settled(_, answer: nil) = machine.state else { return XCTFail("A failed machine's search stood") }
        XCTAssertEqual(machine.handle(search(after: Machine.answerLifetime)), [.startWork(3)])
    }

    func testARunWaitsUntilEveryMachineItStartedWithIsHeardFrom() {
        var machine = machine(after: search())
        XCTAssertFalse(machine.isSettled)
        send(.debounceElapsed(1, both), .answered(1, machine: "studio", [hit]), to: &machine)
        XCTAssertFalse(machine.isSettled)
        send(.cancelled(1), search(), to: &machine)
        XCTAssertFalse(machine.isSettled, "The machine that never answered isn't waited for")
        XCTAssertEqual(machine.run?.replies["studio"]?.hits, [hit])

        // Only the machine that answered can be asked now.
        send(search("scout", .init(askable: ["studio"])), to: &machine)
        XCTAssertTrue(machine.isSettled)
    }

    func testNobodyLeftToAskAfterTheDebounceSettlesWithoutAnAnswer() {
        let machine = machine(after: search(), .debounceElapsed(1, .init(skipped: ["studio"])))
        XCTAssertEqual(machine.run?.skipped, ["studio"])
        guard case .settled(_, answer: nil) = machine.state else { return XCTFail("\(machine.state)") }
    }
}

private extension ISO8601DateFormatter {
    static let fractional: ISO8601DateFormatter = {
        let formatter = ISO8601DateFormatter()
        formatter.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        return formatter
    }()
}

private final class RedrawCount: @unchecked Sendable {
    var value = 0
}

/// The query items of the last request a reply closure saw.
private final class AidenQueryItemsBox: @unchecked Sendable {
    private let lock = NSLock()
    private var items: [String: String] = [:]

    func record(_ url: URL) {
        let found = URLComponents(url: url, resolvingAgainstBaseURL: false)?.queryItems ?? []
        lock.lock()
        items = Dictionary(found.map { ($0.name, $0.value ?? "") }, uniquingKeysWith: { first, _ in first })
        lock.unlock()
    }

    func value(_ name: String) -> String? {
        lock.lock()
        defer { lock.unlock() }
        return items[name]
    }
}

/// Stands in for the machines' Bot search: records who was asked, and answers,
/// fails or holds each (machine, query).
@MainActor
final class AidenBotDesk {
    private struct Key: Hashable {
        let machine: String
        let query: String
    }

    private enum Plan {
        case reply([AidenBotConversationItem])
        case fail
        case hold(ignoringCancellation: Bool)
    }

    struct Failure: Error {}

    private(set) var asks: [String] = []
    private(set) var cancelled: [String] = []
    private var plans: [Key: Plan] = [:]
    private var waiting: [Key: CheckedContinuation<[AidenBotConversationItem], Error>] = [:]

    func reply(_ machine: String, _ query: String, _ items: [AidenBotConversationItem]) {
        plans[Key(machine: machine, query: query)] = .reply(items)
    }

    func fail(_ machine: String, _ query: String) {
        plans[Key(machine: machine, query: query)] = .fail
    }

    func hold(_ machine: String, _ query: String, ignoringCancellation: Bool) {
        plans[Key(machine: machine, query: query)] = .hold(ignoringCancellation: ignoringCancellation)
    }

    func release(_ machine: String, _ query: String, _ items: [AidenBotConversationItem]) {
        waiting.removeValue(forKey: Key(machine: machine, query: query))?.resume(returning: items)
    }

    func search(machine: String, query: String) async throws -> [AidenBotConversationItem] {
        let key = Key(machine: machine, query: query)
        asks.append("\(machine): \(query)")
        switch plans[key] {
        case nil:
            return []
        case .reply(let items):
            return items
        case .fail:
            throw Failure()
        case .hold(let ignoringCancellation):
            if ignoringCancellation {
                return try await withCheckedThrowingContinuation { waiting[key] = $0 }
            }
            return try await withTaskCancellationHandler {
                try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<[AidenBotConversationItem], Error>) in
                    if Task.isCancelled {
                        continuation.resume(throwing: CancellationError())
                    } else {
                        waiting[key] = continuation
                    }
                }
            } onCancel: {
                Task { @MainActor in
                    self.cancelled.append("\(machine): \(query)")
                    self.waiting.removeValue(forKey: key)?.resume(throwing: CancellationError())
                }
            }
        }
    }
}
#endif
