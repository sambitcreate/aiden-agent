#if DEBUG
import XCTest
@testable import AidenOnTheGo

/// The `full` demo answers the revision 71 reads the way a Mac does, through
/// the phone's own decoders.
@MainActor
final class AidenDemoRevision71Tests: XCTestCase {
    private func clients(_ responder: AidenDemoResponder) -> [AidenRemoteClient] {
        AidenDemoHosts.coordinator(.full, responder: responder).installationStore.installations.map {
            AidenRemoteClient(endpoint: $0.endpoint, credential: "demo-test-credential", session: responder.session)
        }
    }

    /// `month` starts on the first of the current month, as `usage-store-core.ts`
    /// does, rather than spanning the whole demo history.
    func testMonthUsageStartsOnTheFirstOfTheMonth() throws {
        let calendar = Calendar.current
        let lateMonth = try XCTUnwrap(calendar.date(from: DateComponents(year: 2026, month: 11, day: 27, hour: 12)))
        let late = AidenDemoFull.usage(range: "month", now: lateMonth, scale: 1)
        XCTAssertEqual(late["startDate"] as? String, "2026-11-01")
        XCTAssertEqual(late["endDate"] as? String, "2026-11-27")
        let days = try XCTUnwrap(late["days"] as? [[String: Any]]).compactMap { $0["date"] as? String }
        XCTAssertFalse(days.isEmpty)
        XCTAssertTrue(days.allSatisfy { $0.hasPrefix("2026-11-") }, "\(days)")

        let firstDay = try XCTUnwrap(calendar.date(from: DateComponents(year: 2026, month: 3, day: 1, hour: 9)))
        let first = AidenDemoFull.usage(range: "month", now: firstDay, scale: 1)
        XCTAssertEqual(first["startDate"] as? String, "2026-03-01")
        XCTAssertEqual(try XCTUnwrap(first["days"] as? [[String: Any]]).compactMap { $0["date"] as? String }, ["2026-03-01"])
    }

    func testFullScenarioServesHostBotRecencyAndSpendByBot() async throws {
        let responder = AidenDemoResponder()
        for client in clients(responder) {
            let server = try await client.server()
            XCTAssertEqual(server.host?.isMac, true)
            XCTAssertEqual(server.host?.isHeadlessServer, false)

            let bots = try await client.bots().bots
            XCTAssertGreaterThan(bots.count, 1)
            XCTAssertTrue(bots.allSatisfy { $0.lastActiveAt != nil }, "every demo Bot has worked")
            let running = try XCTUnwrap(bots.first { $0.sessionState == .running })
            XCTAssertNil(running.lastTurnEnd, "a running Bot's last turn didn't fail or stop")

            let spending = try await client.botSpending()
            let periodStart = try XCTUnwrap(spending.periodStart)
            XCTAssertEqual(Calendar.current.dateInterval(of: .month, for: Date())?.start, periodStart)
            XCTAssertNotNil(spending.row(forBot: running.id))
            XCTAssertTrue(spending.bots.allSatisfy { bot in bots.contains { $0.id == bot.botId } }, "rows name listed Bots")
        }
    }

    func testKeepAwakeKeepsTheSwitchAcrossReads() async throws {
        let responder = AidenDemoResponder()
        let client = try XCTUnwrap(clients(responder).first)
        let before = try await client.keepAwake()
        XCTAssertTrue(before.supported)

        let changed = try await client.updateKeepAwake(revision: before.revision, enabled: !before.enabled)
        XCTAssertEqual(changed.enabled, !before.enabled)
        XCTAssertNotEqual(changed.revision, before.revision)
        let after = try await client.keepAwake()
        XCTAssertEqual(after, changed, "a later read shows the switch as turned")
    }

    func testWorkspacePagesListNewestFirst() async throws {
        let responder = AidenDemoResponder()
        let client = try XCTUnwrap(clients(responder).first)
        let pages = try await client.workspaceArtifacts(workspaceId: AidenDemoFull.gitWorkspaceId)
        XCTAssertEqual(pages.artifacts.count, 3)
        XCTAssertFalse(pages.truncated)
        XCTAssertEqual(pages.artifacts.map(\.updatedAt), pages.artifacts.map(\.updatedAt).sorted(by: >))
        XCTAssertTrue(pages.artifacts.allSatisfy { $0.kind == .page })
        let archived = try await client.workspaceArtifacts(workspaceId: AidenDemoFull.archivedWorkspaceId)
        XCTAssertTrue(archived.artifacts.isEmpty)
    }
}
#endif
