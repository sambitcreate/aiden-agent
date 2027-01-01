import os
import XCTest
@testable import AidenOnTheGo

/// The Usage page against computers of each kind: a revision 71 Mac gives
/// its month and spend by Bot, an older one gives neither, and the
/// page never mixes their spans or waits on what they can't give.
@MainActor
final class AidenUsageMonthLoadTests: XCTestCase {
    private var responder = AidenDemoResponder()
    private var preferences: AidenMachinePreferencesStore!
    private var coordinator: AidenRemoteCoordinator!
    /// Every `range` each computer was asked for, oldest first.
    private let ranges = OSAllocatedUnfairLock(initialState: [String: [String]]())

    override func setUp() async throws {
        responder = AidenDemoResponder()
        preferences = AidenMachinePreferencesStore(defaults: AidenDemoHosts.isolatedDefaults())
        coordinator = AidenDemoHosts.coordinator(
            installations: [
                AidenDemoHosts.installation(instanceId: "studio", name: "Studio"),
                AidenDemoHosts.installation(instanceId: "laptop", name: "Laptop"),
            ],
            responder: responder,
            machinePreferences: preferences
        )
    }

    private func connectAll() async {
        for connection in coordinator.hosts.ordered { await connection.connect() }
    }

    private func usageModel() -> AidenUsageOverviewModel {
        AidenUsageOverviewModel(coordinator: coordinator, preferences: preferences, memory: AidenUsageMemory())
    }

    private func asked(_ instanceId: String) -> [String] {
        ranges.withLock { $0[instanceId] ?? [] }
    }

    /// Answers `GET /usage` for the range asked, costing `cost` a month.
    private func replyToUsage(on instanceId: String, requests: Int, cost: Double = 0) {
        let ranges = ranges
        responder.reply(instanceId: instanceId, path: "/usage", status: 200) { url in
            let range = URLComponents(url: url, resolvingAgainstBaseURL: false)?
                .queryItems?.first { $0.name == "range" }?.value ?? "30d"
            ranges.withLock { $0[instanceId, default: []].append(range) }
            let start = range == "month" ? "2026-11-01" : "2026-10-14"
            let hostedCost = range == "month" ? cost : cost * 2
            return Data("""
            {"range":"\(range)","startDate":"\(start)","endDate":"2026-11-12",
            "totals":{"requests":\(requests),"completedRequests":\(requests),"failedRequests":0,"cancelledRequests":0,
            "reportedTokenRequests":\(requests),"unmeteredRequests":0,"localRequests":0,"costedRequests":\(requests),
            "unpricedHostedRequests":0,"hostedCostUsd":\(hostedCost),"activeDays":1,"currentStreak":1,"longestStreak":1,
            "tokens":{"input":100,"output":0,"cacheRead":0,"cacheWrite":0,"cacheWrite1h":0,"reasoning":0,"total":100}},
            "days":[{"date":"2026-11-12","requests":\(requests),"reportedTokenRequests":\(requests),"unmeteredRequests":0,
            "tokens":{"input":100,"output":0,"cacheRead":0,"cacheWrite":0,"cacheWrite1h":0,"reasoning":0,"total":100},
            "hostedCostUsd":\(hostedCost)}],"models":[]}
            """.utf8)
        }
    }

    /// `GET /server` as a Mac from before revision 71 answers it: no `host`.
    private func answerAsAnOlderMac(_ instanceId: String) throws {
        let installation = try XCTUnwrap(coordinator.hosts.connection(for: instanceId)?.installation)
        let formatter = ISO8601DateFormatter()
        formatter.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        let object: [String: Any] = [
            "protocolVersion": AidenRemoteProtocol.version,
            "instanceId": instanceId,
            "name": installation.name,
            "appVersion": "0.29.0",
            "capabilities": installation.deviceCapabilities.map(\.rawValue),
            "serverCapabilities": (installation.serverCapabilities ?? []).map(\.rawValue),
            "features": installation.serverFeatures,
            "connectionMode": "both",
            "minimumClientVersion": "1.0.0",
            "serverTime": formatter.string(from: Date()),
        ]
        responder.reply(instanceId: instanceId, path: "/server", status: 200, json: try JSONSerialization.data(withJSONObject: object))
    }

    private func replyWithBots(on instanceId: String, _ bots: [(id: String, name: String, spent: Double, limit: Double?)]) throws {
        let period = #""periodStart":"2026-11-01T00:00:00.000Z","periodEnd":"2026-12-01T00:00:00.000Z""#
        let rows = bots.map { bot in
            #"{"botId":"\#(bot.id)","spentUsd":\#(bot.spent),\#(period),"limitUsd":\#(bot.limit.map { "\($0)" } ?? "null")}"#
        }
        responder.reply(instanceId: instanceId, path: "/spending/bots", status: 200, json: Data("""
        {"periodStart":"2026-11-01T00:00:00.000Z","bots":[\(rows.joined(separator: ","))]}
        """.utf8))
        let summaries: [[String: Any]] = bots.map { bot in
            [
                "id": bot.id, "name": bot.name, "purpose": "",
                "avatar": ["semantic": ["version": 1, "shape": "hex", "color": "mint"]],
                "health": "ready", "sessionState": "idle",
                "createdAt": "2026-11-01T10:00:00.000Z", "updatedAt": "2026-11-01T10:00:00.000Z",
                "revision": "bot_revision_\(bot.id)",
            ]
        }
        responder.reply(instanceId: instanceId, path: "/bots", status: 200, json: try JSONSerialization.data(withJSONObject: [
            "bots": summaries, "maxBots": AidenBotWire.maxBots,
        ]))
    }

    private func spendingRequests(on instanceId: String) -> Int {
        responder.requests(instanceId: instanceId).filter { $0 == "GET /spending/bots" }.count
    }

    // MARK: The month

    func testMacsThatGiveTheirMonthShowItsCostAsTheLargeFigure() async throws {
        replyToUsage(on: "studio", requests: 2, cost: 12.5)
        replyToUsage(on: "laptop", requests: 1, cost: 4.9)
        await connectAll()
        let model = usageModel()

        await model.load()

        XCTAssertEqual(model.window, .month)
        XCTAssertEqual(asked("studio"), ["month"])
        XCTAssertEqual(asked("laptop"), ["month"])
        let overview = model.overview
        XCTAssertEqual(overview.hostedCostUsd, 17.4, accuracy: 0.0001)
        XCTAssertTrue(overview.showsCost)
        XCTAssertEqual(overview.totalRequests, 3)
    }

    func testAMacThatTurnsTheMonthDownPutsThePageOnThirtyDays() async throws {
        replyToUsage(on: "studio", requests: 2, cost: 12.5)
        replyToUsage(on: "laptop", requests: 1, cost: 4.9)
        responder.reply(instanceId: "studio", path: "/usage", query: "range=month", status: 400, json: Data(
            #"{"error":{"code":"invalid_request","message":"Unknown range.","requestId":"request_1","retryable":false}}"#.utf8
        ))
        await connectAll()
        let model = usageModel()

        let firstKey = model.loadKey
        await model.load()

        XCTAssertEqual(model.window, .last30Days, "One computer can't give the month, so neither shows it")
        XCTAssertNotEqual(model.loadKey, firstKey, "The page's load task starts again for 30 days")
        await model.load()

        XCTAssertEqual(asked("studio"), ["30d"], "The turned-down month never reached the reply")
        XCTAssertEqual(asked("laptop"), ["month", "30d"])
        let overview = model.overview
        XCTAssertEqual(overview.window, .last30Days)
        XCTAssertEqual(overview.totalRequests, 3, "Both computers' 30 days, never one's month and the other's 30 days")
        XCTAssertFalse(overview.showsCost, "Over 30 days there is no month's cost to show")
        XCTAssertEqual(model.readings.map(\.phase), [.answered, .answered])
    }

    func testAnOlderMacIsAskedOnlyForThirtyDaysAndNeverForSpendByBot() async throws {
        try answerAsAnOlderMac("laptop")
        replyToUsage(on: "studio", requests: 2, cost: 12.5)
        replyToUsage(on: "laptop", requests: 1)
        try replyWithBots(on: "laptop", [("relay", "Relay", 5, nil)])
        await connectAll()
        let model = usageModel()

        await model.load()

        XCTAssertEqual(model.window, .last30Days)
        XCTAssertEqual(asked("laptop"), ["30d"], "No request it would turn down")
        XCTAssertEqual(spendingRequests(on: "laptop"), 0)

        model.select(.machine("studio"))
        XCTAssertEqual(model.window, .month, "On its own, the newer Mac shows its month")
    }

    // MARK: By Bot

    func testEachBotsSpendIsNamedFromItsOwnMac() async throws {
        replyToUsage(on: "studio", requests: 2, cost: 12.5)
        replyToUsage(on: "laptop", requests: 1, cost: 4.9)
        try replyWithBots(on: "studio", [("relay", "Relay", 17.4, 20), ("scout", "Scout", 3.15, nil)])
        await connectAll()
        let model = usageModel()

        await model.load()

        guard case let .rows(rows) = model.botSection else { return XCTFail("\(model.botSection)") }
        XCTAssertEqual(rows.map(\.name), ["Relay", "Scout"])
        let english = Locale(identifier: "en_US")
        XCTAssertEqual(rows.map { $0.amount(locale: english) }, ["$17.40", "$3.15"])
        XCTAssertEqual(rows.first?.detail(locale: english), "$20.00 limit", "Only one Mac has Bots that spent, so none is named")
        XCTAssertEqual(spendingRequests(on: "laptop"), 1, "The laptop was asked; its 404 adds nothing")
    }

    func testNoMacThatGivesSpendByBotHidesTheSectionWithoutWaiting() async throws {
        replyToUsage(on: "studio", requests: 2, cost: 12.5)
        replyToUsage(on: "laptop", requests: 1, cost: 4.9)
        await connectAll()
        let model = usageModel()

        await model.load()

        XCTAssertEqual(model.botSection, .hidden, "Both answered 404, so nothing is left loading")
        await model.load()
        XCTAssertEqual(spendingRequests(on: "studio"), 1, "A Mac that doesn't serve it isn't asked again")
    }

    func testAMacNotYetSayingWhatItIsIsAskedOnceItAnswersAndKeepsItsSavedSpend() async throws {
        replyToUsage(on: "studio", requests: 2, cost: 12.5)
        replyToUsage(on: "laptop", requests: 1, cost: 4.9)
        try replyWithBots(on: "studio", [("relay", "Relay", 6, nil)])
        await connectAll()
        let studio = try XCTUnwrap(coordinator.hosts.connection(for: "studio"))
        let server = try XCTUnwrap(studio.server)
        let memory = AidenUsageMemory()

        // Connected, but `GET /server` hasn't answered yet.
        studio.adopt(server: nil)
        let first = AidenUsageOverviewModel(coordinator: coordinator, preferences: preferences, memory: memory)
        let unknownKey = first.loadKey
        await first.load()
        XCTAssertEqual(spendingRequests(on: "studio"), 0, "Nothing is asked of a computer whose kind isn't known")
        XCTAssertNotEqual(first.botSection, .loading, "Nor is the section left waiting on it")

        studio.adopt(server: server)
        XCTAssertNotEqual(first.loadKey, unknownKey, "Its answer starts the page's load again")
        await first.load()
        XCTAssertEqual(spendingRequests(on: "studio"), 1, "Not written off as a computer that doesn't serve it")
        guard case let .rows(rows) = first.botSection else { return XCTFail("\(first.botSection)") }
        XCTAssertEqual(rows.map(\.name), ["Relay"])

        // Back on the page later, reconnected but not yet answered again.
        studio.adopt(server: nil)
        let later = AidenUsageOverviewModel(coordinator: coordinator, preferences: preferences, memory: memory)
        await later.load()
        XCTAssertEqual(spendingRequests(on: "studio"), 1)
        guard case let .rows(saved) = later.botSection else { return XCTFail("The saved spend was dropped: \(later.botSection)") }
        XCTAssertEqual(saved.map(\.name), ["Relay"])
    }

    func testAnOfflineMacKeepsItsLastSpendMarkedAsSaved() async throws {
        replyToUsage(on: "studio", requests: 2, cost: 12.5)
        replyToUsage(on: "laptop", requests: 1, cost: 4.9)
        try replyWithBots(on: "studio", [("relay", "Relay", 17.4, nil)])
        try replyWithBots(on: "laptop", [("relay", "Relay", 4, nil)])
        await connectAll()
        let model = usageModel()
        await model.load()

        responder.fail(instanceId: "laptop", path: "*", code: .notConnectedToInternet)
        try await XCTUnwrap(coordinator.hosts.connection(for: "laptop")).connect(over: .probe)
        await model.load()

        guard case let .rows(rows) = model.botSection else { return XCTFail("\(model.botSection)") }
        let english = Locale(identifier: "en_US")
        XCTAssertEqual(rows.map { $0.detail(locale: english) }, ["Studio", "Laptop · Last saved"])
    }

    // MARK: Requests that end early

    private func waitFor(_ condition: () -> Bool, line: UInt = #line) async {
        for _ in 0..<1_000 where !condition() { try? await Task.sleep(for: .milliseconds(5)) }
        XCTAssertTrue(condition(), "Never settled", line: line)
    }

    private func usageRequests(on instanceId: String) -> Int {
        responder.requests(instanceId: instanceId).filter { $0 == "GET /usage" }.count
    }

    func testARefreshThatFailsKeepsTheFiguresAndSaysSo() async throws {
        replyToUsage(on: "studio", requests: 2, cost: 12.5)
        replyToUsage(on: "laptop", requests: 1, cost: 4.9)
        try replyWithBots(on: "studio", [("relay", "Relay", 17.4, nil)])
        await connectAll()
        let model = usageModel()
        model.select(.machine("studio"))
        await model.load()

        responder.fail(instanceId: "studio", path: "/usage", code: .timedOut)
        responder.fail(instanceId: "studio", path: "/spending/bots", code: .timedOut)
        await model.load(refresh: true)

        XCTAssertEqual(model.readings.map(\.phase), [.failed])
        XCTAssertEqual(model.readings.first?.summary?.totals.requests, 2)
        guard case let .rows(rows) = model.botSection else { return XCTFail("\(model.botSection)") }
        XCTAssertEqual(rows.first?.detail(locale: Locale(identifier: "en_US")), "Last saved")
    }

    /// A stopped page leaves its computers unasked, and its next load asks them.
    func testALoadThatIsStoppedIsAskedAgainByTheNext() async throws {
        replyToUsage(on: "studio", requests: 2, cost: 12.5)
        try replyWithBots(on: "studio", [("relay", "Relay", 6, nil)])
        await connectAll()
        let model = usageModel()
        model.select(.machine("studio"))
        let releaseUsage = responder.hold(instanceId: "studio", path: "/usage")
        let releaseSpend = responder.hold(instanceId: "studio", path: "/spending/bots")
        let stopped = Task { await model.load() }
        await waitFor { self.usageRequests(on: "studio") == 1 && self.spendingRequests(on: "studio") == 1 }
        XCTAssertEqual(model.readings.map(\.phase), [.loading])
        XCTAssertEqual(model.botSection, .loading)

        stopped.cancel()
        await stopped.value
        releaseUsage()
        releaseSpend()
        XCTAssertEqual(model.readings.map(\.phase), [.loading], "Unasked, not failed")
        await model.load()

        XCTAssertEqual(model.readings.map(\.phase), [.answered])
        guard case .rows = model.botSection else { return XCTFail("\(model.botSection)") }
    }

    func testFiguresAreAskedForAgainOnceTheirComputerIsBack() async throws {
        replyToUsage(on: "studio", requests: 2, cost: 12.5)
        await connectAll()
        let model = usageModel()
        model.select(.machine("studio"))
        let studio = try XCTUnwrap(coordinator.hosts.connection(for: "studio"))
        let release = responder.hold(instanceId: "studio", path: "/usage")
        let dropped = Task { await model.load() }
        await waitFor { self.usageRequests(on: "studio") == 1 }

        studio.disconnect()
        release()
        await dropped.value
        XCTAssertNil(model.readings.first?.summary, "An answer from before the drop isn't shown")
        await studio.connect()
        await model.load()

        XCTAssertEqual(model.readings.map(\.phase), [.answered])
        XCTAssertEqual(model.overview.totalRequests, 2)
    }

    /// All computers moves the page to 30 days while the month is on its way.
    func testAComputersNewestSpanIsTheOneKept() async throws {
        try answerAsAnOlderMac("laptop")
        replyToUsage(on: "studio", requests: 2, cost: 12.5)
        replyToUsage(on: "laptop", requests: 1)
        await connectAll()
        let model = usageModel()
        model.select(.machine("studio"))
        let release = responder.hold(instanceId: "studio", path: "/usage", query: "range=month")
        let month = Task { await model.load() }
        await waitFor { self.usageRequests(on: "studio") == 1 }

        model.select(.all)
        await model.load()
        XCTAssertEqual(model.readings.map(\.phase), [.answered, .answered])
        release()
        await month.value

        model.select(.machine("studio"))
        XCTAssertEqual(model.readings.map(\.phase), [.loading])
        XCTAssertNil(model.readings.first?.summary, "The overtaken month was kept")
        await model.load()
        XCTAssertEqual(model.readings.map(\.phase), [.answered])
        XCTAssertTrue(model.overview.showsCost)
    }

    /// The page's load starts again while the first one's spend is still on
    /// its way, and then the first one goes.
    func testSpendALaterLoadWaitedOnIsStillAskedForWhenTheFirstLoadGoes() async throws {
        replyToUsage(on: "studio", requests: 2, cost: 12.5)
        try replyWithBots(on: "studio", [("relay", "Relay", 6, nil)])
        await connectAll()
        let model = usageModel()
        model.select(.machine("studio"))
        let release = responder.hold(instanceId: "studio", path: "/spending/bots")
        let releaseUsage = responder.hold(instanceId: "studio", path: "/usage")
        let first = Task { await model.load() }
        await waitFor { self.usageRequests(on: "studio") == 1 && self.spendingRequests(on: "studio") == 1 }
        let second = Task { await model.load() }
        await waitFor { self.usageRequests(on: "studio") == 2 }
        try await Task.sleep(for: .milliseconds(100))

        first.cancel()
        await first.value
        release()
        releaseUsage()
        await second.value

        guard case let .rows(rows) = model.botSection else { return XCTFail("\(model.botSection)") }
        XCTAssertEqual(rows.map(\.name), ["Relay"])
    }

    func testSpendIsAskedForAgainOnceItsComputerIsBack() async throws {
        replyToUsage(on: "studio", requests: 2, cost: 12.5)
        try replyWithBots(on: "studio", [("relay", "Relay", 6, nil)])
        await connectAll()
        let model = usageModel()
        model.select(.machine("studio"))
        let studio = try XCTUnwrap(coordinator.hosts.connection(for: "studio"))
        let release = responder.hold(instanceId: "studio", path: "/spending/bots")
        let dropped = Task { await model.load() }
        await waitFor { self.spendingRequests(on: "studio") == 1 }

        studio.disconnect()
        release()
        await dropped.value
        await studio.connect()
        await model.load()

        guard case let .rows(rows) = model.botSection else { return XCTFail("\(model.botSection)") }
        XCTAssertEqual(rows.map(\.name), ["Relay"])
    }
}
