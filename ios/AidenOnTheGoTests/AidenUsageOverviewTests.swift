import XCTest
@testable import AidenOnTheGo

/// The Usage page's figures for All computers are each computer's own usage,
/// added up on the phone.
@MainActor
final class AidenUsageOverviewTests: XCTestCase {
    private func tokens(_ total: Int) -> AidenUsageTokens {
        AidenUsageTokens(input: total, output: 0, cacheRead: 0, cacheWrite: 0, cacheWrite1h: nil, reasoning: 0, total: total)
    }

    private func model(_ label: String, provider: String = "provider_demo", runs: Int) -> AidenUsageModel {
        AidenUsageModel(
            providerId: provider, providerLabel: "Demo", modelId: label.lowercased(), modelLabel: label, local: false,
            requests: runs, reportedTokenRequests: runs, unmeteredRequests: 0, tokens: tokens(0), hostedCostUsd: 0
        )
    }

    /// One machine's 30 days ending on `end`, with tokens on the given days.
    private func summary(end: String, days: [String: Int], models: [AidenUsageModel] = []) -> AidenUsageSummary {
        let total = days.values.reduce(0, +)
        let requests = models.reduce(0) { $0 + $1.requests }
        return AidenUsageSummary(
            range: "30d",
            startDate: "2026-07-21",
            endDate: end,
            totals: AidenUsageTotals(
                requests: requests, completedRequests: requests, failedRequests: 0, cancelledRequests: 0,
                reportedTokenRequests: requests, unmeteredRequests: 0, localRequests: 0, costedRequests: 0,
                unpricedHostedRequests: 0, hostedCostUsd: 0, activeDays: days.count, currentStreak: 0,
                longestStreak: 0, tokens: tokens(total)
            ),
            days: days.sorted { $0.key < $1.key }.map {
                AidenUsageDay(date: $0.key, requests: 1, reportedTokenRequests: 1, unmeteredRequests: 0, tokens: tokens($0.value), hostedCostUsd: 0)
            },
            models: models
        )
    }

    private func reading(_ id: String, _ phase: AidenUsageHostReading.Phase, _ summary: AidenUsageSummary?) -> AidenUsageHostReading {
        AidenUsageHostReading(
            label: AidenMachineLabel(instanceId: id, name: id.capitalized, symbol: .laptop, color: .blue),
            phase: phase,
            summary: summary
        )
    }

    func testAllComputersAddsTokensDaysAndModelRunsAcrossMachines() {
        let studio = summary(
            end: "2026-08-19",
            days: ["2026-08-19": 1_000, "2026-08-10": 200],
            models: [model("Large", runs: 100), model("Fast", runs: 5)]
        )
        let laptop = summary(
            end: "2026-08-19",
            days: ["2026-08-19": 500],
            models: [model("Large", runs: 28), model("Small", runs: 41), model("Tiny", runs: 2)]
        )

        let overview = AidenUsageOverview.make([reading("studio", .answered, studio), reading("laptop", .answered, laptop)])

        XCTAssertEqual(overview.totalTokens, 1_700)
        XCTAssertEqual(overview.totalRequests, 176)
        XCTAssertEqual(overview.days.count, 30)
        XCTAssertEqual(overview.days.last, AidenUsageHeatmapDay(date: "2026-08-19", tokens: 1_500))
        XCTAssertEqual(overview.days.first { $0.date == "2026-08-10" }?.tokens, 200)
        XCTAssertEqual(overview.models.map(\.label), ["Large", "Small", "Fast"], "Most runs first, three at most")
        XCTAssertEqual(overview.models.map(\.requests), [128, 41, 5])
    }

    func testTheHeatmapEndsOnTheNewestDayAnyMachineReported() {
        let fresh = summary(end: "2026-08-19", days: ["2026-08-19": 10])
        let saved = summary(end: "2026-08-01", days: ["2026-08-01": 7, "2026-07-01": 3])

        let overview = AidenUsageOverview.make([reading("studio", .answered, fresh), reading("laptop", .offline, saved)])

        XCTAssertEqual(overview.days.first?.date, "2026-07-21")
        XCTAssertEqual(overview.days.last?.date, "2026-08-19")
        XCTAssertEqual(overview.days.first { $0.date == "2026-08-01" }?.tokens, 7)
        XCTAssertNil(overview.days.first { $0.date == "2026-07-01" }, "A day outside the window isn't drawn")
    }

    func testAMachineWithoutFiguresIsLeftOutAndOneThatDoesntShareIsNeverCounted() {
        let studio = summary(end: "2026-08-19", days: ["2026-08-19": 10], models: [model("Large", runs: 3)])
        let readings = [
            reading("studio", .answered, studio),
            reading("laptop", .offline, nil),
            reading("mini", .notShared, studio),
        ]

        let overview = AidenUsageOverview.make(readings)

        XCTAssertEqual(overview.totalTokens, 10)
        XCTAssertEqual(overview.totalRequests, 3)
        XCTAssertEqual(readings.map(\.isCounted), [true, false, false])
    }

    func testThePageDrawsItsOutlineOnlyWhileFiguresAreOnTheWay() {
        XCTAssertTrue(AidenUsageOverview.make([reading("studio", .loading, nil)]).isPlaceholder)
        XCTAssertFalse(AidenUsageOverview.make([reading("studio", .offline, nil)]).isPlaceholder, "Nothing is coming")

        let saved = summary(end: "2026-08-19", days: ["2026-08-19": 4])
        let refreshing = AidenUsageOverview.make([reading("studio", .loading, saved)])
        XCTAssertFalse(refreshing.isPlaceholder, "Saved figures show at once while new ones load")
        XCTAssertEqual(refreshing.totalTokens, 4)
        XCTAssertTrue(reading("studio", .loading, saved).showsSavedFigures)
        XCTAssertFalse(reading("studio", .answered, saved).showsSavedFigures)
    }

    func testTheLargeFigureIsCompact() {
        let locale = Locale(identifier: "en_US")
        XCTAssertEqual(AidenUsagePresentation.compactTokenCount(1_234_567, locale: locale), "1.2M")
        XCTAssertEqual(AidenUsagePresentation.compactTokenCount(840_000, locale: locale), "840K")
        XCTAssertEqual(AidenUsagePresentation.compactTokenCount(0, locale: locale), "0")
    }

    func testMemoryForgetsMachinesNoLongerPaired() {
        let memory = AidenUsageMemory()
        let figures = summary(end: "2026-08-19", days: [:])
        memory.remember(figures, for: "studio")
        memory.remember(figures, for: "laptop")

        memory.keepOnly(["studio"])

        XCTAssertEqual(memory.summary(for: "studio"), figures)
        XCTAssertNil(memory.summary(for: "laptop"))
    }
}
