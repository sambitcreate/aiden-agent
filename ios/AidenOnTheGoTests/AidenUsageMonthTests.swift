import XCTest
@testable import AidenOnTheGo

/// This month's Usage (revision 71): one span for the whole page, the hosted
/// cost as the large figure only when there is one, and spend by Bot named
/// from each computer's own Bot list.
@MainActor
final class AidenUsageMonthTests: XCTestCase {
    private func tokens(_ total: Int) -> AidenUsageTokens {
        AidenUsageTokens(
            input: total, output: 0, cacheRead: 0, cacheWrite: 0, cacheWrite1h: nil, reasoning: 0, total: total)
    }

    private func summary(
        range: String = "month",
        start: String = "2026-11-01",
        end: String = "2026-11-12",
        cost: Double,
        unpriced: Int = 0,
        days: [String: Int] = ["2026-11-12": 400]
    ) -> AidenUsageSummary {
        AidenUsageSummary(
            range: range,
            startDate: start,
            endDate: end,
            totals: AidenUsageTotals(
                requests: 3, completedRequests: 3, failedRequests: 0, cancelledRequests: 0,
                reportedTokenRequests: 3, unmeteredRequests: 0, localRequests: 0, costedRequests: 3,
                unpricedHostedRequests: unpriced, hostedCostUsd: cost, activeDays: days.count, currentStreak: 1,
                longestStreak: 1, tokens: tokens(days.values.reduce(0, +))
            ),
            days: days.sorted { $0.key < $1.key }.map {
                AidenUsageDay(
                    date: $0.key, requests: 1, reportedTokenRequests: 1, unmeteredRequests: 0, tokens: tokens($0.value),
                    hostedCostUsd: 0)
            },
            models: []
        )
    }

    private func label(_ id: String) -> AidenMachineLabel {
        AidenMachineLabel(instanceId: id, name: id.capitalized, kind: .macbook, finish: .blue)
    }

    private func reading(_ id: String, _ summary: AidenUsageSummary?, phase: AidenUsageHostReading.Phase = .answered)
        -> AidenUsageHostReading
    {
        AidenUsageHostReading(label: label(id), phase: phase, summary: summary)
    }

    private var utc: Calendar {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(identifier: "UTC")!
        return calendar
    }

    private func day(_ text: String) -> Date {
        let formatter = ISO8601DateFormatter()
        formatter.formatOptions = [.withFullDate]
        return formatter.date(from: text)!
    }

    private func spend(
        _ botId: String,
        _ name: String,
        _ usd: Double,
        limit: Double? = nil,
        since start: String = "2026-11-01"
    ) -> AidenUsageBotSpend {
        AidenUsageBotSpend(
            botId: botId, name: name, avatar: .recipe(AidenBotAvatarRecipe(shape: .hex, color: .mint)),
            spentUsd: usd, limitUsd: limit, periodStart: day(start)
        )
    }

    // MARK: The span

    func testThePageReadsTheMonthOnlyWhenEveryComputerHeardFromCanGiveIt() {
        XCTAssertEqual(AidenUsageWindow.pick([true, true]), .month)
        XCTAssertEqual(
            AidenUsageWindow.pick([true, nil]), .month, "A computer not heard from yet doesn't hold the page back")
        XCTAssertEqual(AidenUsageWindow.pick([true, false]), .last30Days, "A month is never added to 30 days")
        XCTAssertEqual(AidenUsageWindow.pick([nil]), .last30Days, "Nothing known is the span every computer can give")
        XCTAssertEqual(AidenUsageWindow.pick([]), .last30Days)
    }

    func testOnlyAnInvalidRequestReadsAsTheMonthTurnedDown() throws {
        func error(_ status: Int, _ code: String) throws -> Error {
            let envelope = try AidenRemoteJSONDecoder.decode(
                AidenRemoteErrorEnvelope.self,
                from: Data(
                    """
                    {"error":{"code":"\(code)","message":"No.","requestId":"request_1","retryable":false}}
                    """.utf8))
            return AidenRemoteClientError.server(statusCode: status, body: envelope.error)
        }

        XCTAssertTrue(AidenUsageWindow.refusesMonth(try error(400, "invalid_request")))
        XCTAssertFalse(
            AidenUsageWindow.refusesMonth(try error(500, "internal_error")),
            "A failure is tried again, not taken as an older Mac")
        XCTAssertFalse(AidenUsageWindow.refusesMonth(try error(403, "capability_denied")))
        XCTAssertFalse(AidenUsageWindow.refusesMonth(URLError(.timedOut)))
    }

    func testAMonthTurnedDownStaysTurnedDownWhateverTheServerSaid() {
        let memory = AidenUsageMemory()
        XCTAssertNil(memory.supportsMonth("studio"), "Never reached")

        memory.learnMonthSupport(true, for: "studio")
        memory.remember(summary(cost: 4), for: "studio")
        memory.refuseMonth(for: "studio")
        memory.learnMonthSupport(true, for: "studio")

        XCTAssertEqual(memory.supportsMonth("studio"), false)
        XCTAssertNil(memory.summary(for: "studio", range: "month"), "Its month figures are dropped with it")
    }

    func testFiguresAreKeptForTheSpanTheyCover() {
        let memory = AidenUsageMemory()
        memory.remember(summary(range: "30d", start: "2026-10-14", cost: 1), for: "studio")
        memory.remember(summary(cost: 9), for: "studio")

        XCTAssertEqual(memory.summary(for: "studio")?.totals.hostedCostUsd, 1)
        XCTAssertEqual(memory.summary(for: "studio", range: "month")?.totals.hostedCostUsd, 9)
        XCTAssertNil(memory.summary(for: "laptop", range: "month"))
    }

    // MARK: The month's figures

    func testTheMonthsHeatmapRunsFromTheFirstToTheNewestDay() {
        let overview = AidenUsageOverview.make(
            [reading("studio", summary(cost: 2, days: ["2026-11-03": 100, "2026-11-12": 50]))],
            window: .month
        )

        XCTAssertEqual(overview.days.count, 12)
        XCTAssertEqual(overview.days.first?.date, "2026-11-01")
        XCTAssertEqual(overview.days.last?.date, "2026-11-12")
        XCTAssertEqual(overview.totalTokens, 150)
        XCTAssertEqual(overview.windowPhrase, "this month")
    }

    func testTheMonthAddsUpHostedCostAndRunsWithoutAPrice() {
        let overview = AidenUsageOverview.make(
            [
                reading("studio", summary(cost: 12.5, unpriced: 2)),
                reading("laptop", summary(cost: 4.9, unpriced: 1)),
                reading("mini", nil, phase: .offline),
            ],
            window: .month
        )

        XCTAssertEqual(overview.hostedCostUsd, 17.4, accuracy: 0.0001)
        XCTAssertEqual(overview.unpricedHostedRequests, 3)
        XCTAssertTrue(overview.showsCost)
        XCTAssertEqual(overview.formattedCost(locale: Locale(identifier: "en_US")), "$17.40")
    }

    func testAnOfflineComputersMonthFromBeforeTheTurnIsNotThisMonth() {
        let overview = AidenUsageOverview.make(
            [
                reading("studio", summary(start: "2026-12-01", end: "2026-12-02", cost: 2, days: ["2026-12-02": 100])),
                reading(
                    "mini", summary(start: "2026-11-01", end: "2026-11-30", cost: 30, days: ["2026-11-30": 900]),
                    phase: .offline),
            ],
            window: .month
        )

        XCTAssertEqual(overview.hostedCostUsd, 2, accuracy: 0.0001, "November's saved cost isn't December's")
        XCTAssertEqual(overview.totalTokens, 100)
        XCTAssertEqual(overview.days.first?.date, "2026-12-01")

        let answered = AidenUsageOverview.make(
            [
                reading("studio", summary(start: "2026-12-01", end: "2026-12-01", cost: 2, days: ["2026-12-01": 100])),
                reading("laptop", summary(start: "2026-11-01", end: "2026-11-30", cost: 3, days: ["2026-11-30": 50])),
            ],
            window: .month
        )
        XCTAssertEqual(
            answered.hostedCostUsd, 5, accuracy: 0.0001,
            "A computer that just answered is in its own month, even a time zone behind")
    }

    func testTheLargeFigureIsNeverZeroDollars() {
        let free = AidenUsageOverview.make([reading("studio", summary(cost: 0.004))], window: .month)
        XCTAssertFalse(free.showsCost, "Less than a cent would read as $0.00, so the cost row stays hidden")

        let older = AidenUsageOverview.make([reading("studio", summary(range: "30d", start: "2026-10-14", cost: 40))])
        XCTAssertFalse(older.showsCost, "Over 30 days the cost isn't a month's")
        XCTAssertEqual(older.days.count, 30)
        XCTAssertEqual(older.windowPhrase, "last 30 days")
    }

    // MARK: By Bot

    func testSpendIsNamedFromTheComputersBotsAndNothingIsLeftUnnamed() throws {
        let spending = try AidenRemoteJSONDecoder.decode(
            AidenBotSpendingList.self,
            from: Data(
                """
                {"periodStart":"2026-11-01T00:00:00.000Z","bots":[
                {"botId":"relay","spentUsd":17.4,"periodStart":"2026-11-01T00:00:00.000Z","periodEnd":"2026-12-01T00:00:00.000Z","limitUsd":20},
                {"botId":"gone","spentUsd":5,"periodStart":"2026-11-01T00:00:00.000Z","periodEnd":"2026-12-01T00:00:00.000Z","limitUsd":null},
                {"botId":"scout","spentUsd":3.15,"periodStart":"2026-11-01T00:00:00.000Z","periodEnd":"2026-12-01T00:00:00.000Z","limitUsd":null}
                ]}
                """.utf8))
        func bot(_ id: String, _ name: String) throws -> AidenBotSummary {
            try AidenRemoteJSONDecoder.decode(
                AidenBotSummary.self,
                from: JSONSerialization.data(withJSONObject: [
                    "id": id, "name": name, "purpose": "",
                    "avatar": ["semantic": ["version": 1, "shape": "hex", "color": "mint"]],
                    "health": "ready", "sessionState": "idle",
                    "createdAt": "2026-11-01T10:00:00.000Z", "updatedAt": "2026-11-01T10:00:00.000Z",
                    "revision": "bot_revision_\(id)",
                ]))
        }

        let named = AidenUsageBotSpend.named(spending, bots: [try bot("scout", "Scout"), try bot("relay", "Relay")])

        XCTAssertEqual(
            named.map(\.name), ["Relay", "Scout"], "A Bot the list doesn't have has no name to show, so it is left out")
        XCTAssertEqual(named.first?.limitUsd, 20)
        XCTAssertNil(named.last?.limitUsd)
    }

    func testOneComputersBotsAreListedMostSpentFirstWithoutItsName() throws {
        let section = AidenUsageBotSection.make(
            [(label("studio"), [spend("scout", "Scout", 3.15), spend("relay", "Relay", 17.4, limit: 20)], false)],
            isLoading: false
        )

        guard case .rows(let rows) = section else { return XCTFail("\(section)") }
        XCTAssertEqual(rows.map(\.name), ["Relay", "Scout"])
        let english = Locale(identifier: "en_US")
        XCTAssertEqual(rows.map { $0.amount(locale: english) }, ["$17.40", "$3.15"])
        XCTAssertEqual(rows.first?.detail(locale: english), "$20.00 limit")
        XCTAssertNil(rows.last?.detail(locale: english), "One computer's page doesn't name it on every row")
    }

    func testBotsFromSeveralComputersSayWhichAndWhetherTheAmountIsSaved() throws {
        let section = AidenUsageBotSection.make(
            [
                (label("studio"), [spend("relay", "Relay", 17.4)], false),
                (label("laptop"), [spend("relay", "Relay", 21)], true),
                (label("mini"), [], false),
            ],
            isLoading: true
        )

        guard case .rows(let rows) = section else { return XCTFail("\(section)") }
        XCTAssertEqual(
            rows.map(\.id), ["laptop/relay", "studio/relay"], "Two Bots with one name on two computers stay apart")
        XCTAssertEqual(rows.map { $0.detail(locale: Locale(identifier: "en_US")) }, ["Laptop · Last saved", "Studio"])
    }

    func testTheFooterNamesTheSpanTheAmountsCover() throws {
        let english = Locale(identifier: "en_US")
        func rows(_ spends: [(String, AidenUsageBotSpend)]) throws -> [AidenUsageBotRow] {
            let section = AidenUsageBotSection.make(spends.map { (label($0.0), [$0.1], false) }, isLoading: false)
            guard case .rows(let rows) = section else { throw XCTSkip("\(section)") }
            return rows
        }

        let calendarMonth = try rows([("studio", spend("relay", "Relay", 4))])
        XCTAssertEqual(
            AidenUsageBotSection.footer(for: calendarMonth, calendar: utc, locale: english),
            "Each Bot’s spend this month.")

        let moved = try rows([("studio", spend("relay", "Relay", 4, since: "2026-11-12"))])
        XCTAssertEqual(
            AidenUsageBotSection.footer(for: moved, calendar: utc, locale: english), "Each Bot’s spend since Nov 12.")

        let mixed = try rows([
            ("studio", spend("relay", "Relay", 4, since: "2026-11-12")),
            ("laptop", spend("scout", "Scout", 2)),
        ])
        XCTAssertEqual(
            AidenUsageBotSection.footer(for: mixed, calendar: utc, locale: english),
            "Each Bot’s spend since its computer’s spending month began.",
            "Two computers' months that start on different days aren't one span"
        )
    }

    func testTheSectionWaitsOnlyWhileAComputerThatGivesItIsAnswering() {
        XCTAssertEqual(AidenUsageBotSection.make([], isLoading: true), .loading)
        XCTAssertEqual(AidenUsageBotSection.make([], isLoading: false), .hidden)
        XCTAssertEqual(
            AidenUsageBotSection.make([(label("studio"), [], false)], isLoading: false), .hidden,
            "No Bot spent anything")
    }
}
