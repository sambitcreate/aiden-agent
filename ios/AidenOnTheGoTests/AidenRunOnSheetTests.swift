#if DEBUG
import XCTest
@testable import AidenOnTheGo

/// The Run on sheet's rows: what each computer says about itself, and which
/// one new work starts on.
final class AidenRunOnSheetTests: XCTestCase {
    private let now = Date(timeIntervalSince1970: 1_787_100_000)

    private func row(
        _ id: String,
        _ name: String,
        status: AidenMachineStatus = .online,
        symbol: AidenMachineSymbol = .desktop,
        selected: Bool = false,
        lastConnected: Date? = nil
    ) -> AidenMachineRow {
        AidenMachineRow(
            id: id, ownName: name, name: name, identitySuffix: nil, symbol: symbol, color: .blue,
            isHidden: false, isSelected: selected, status: status, isReconnecting: false,
            transport: "Local Network", lastConnectedAt: lastConnected, workspaceCount: 1
        )
    }

    private func computers(
        _ rows: [AidenMachineRow],
        activity: [String: AidenRunOnResolver.Activity] = [:],
        hints: [String: AidenRunOnHint] = [:],
        selection: String? = nil
    ) -> [AidenRunOnComputer] {
        AidenRunOnResolver.computers(rows: rows, activity: activity, hints: hints, selection: selection, now: now)
    }

    func testAnOnlineComputerSaysWhatIsRunningOnIt() {
        let listed = computers(
            [row("studio", "Studio Mac"), row("laptop", "Laptop", symbol: .laptop), row("mini", "Mini")],
            activity: [
                "studio": .init(runningBots: 3, runningChats: 0),
                "laptop": .init(runningBots: 1, runningChats: 2),
                "mini": .init(runningBots: 0, runningChats: 0),
            ]
        )
        XCTAssertEqual(listed.map(\.status), [
            "Online · 3 Bots running",
            "Online · 1 Bot, 2 chats running",
            "Online",
        ])
        XCTAssertEqual(listed.map(\.tone), [.success, .success, .success])
        XCTAssertEqual(listed[1].kind, .laptop)
        XCTAssertTrue(listed.allSatisfy(\.canBeChosen))
    }

    /// A machine the Inbox can't read has no Bot count; its running chats
    /// still show, and nothing is guessed.
    func testAnUnreadBotCountIsLeftOut() {
        XCTAssertNil(AidenRunOnResolver.running(.init(runningBots: nil, runningChats: 0)))
        XCTAssertEqual(AidenRunOnResolver.running(.init(runningBots: nil, runningChats: 1)), "1 chat running")
        XCTAssertEqual(AidenRunOnResolver.running(.init(runningBots: 2, runningChats: 1)), "2 Bots, 1 chat running")
        XCTAssertEqual(AidenRunOnResolver.running(.init(runningBots: 0, runningChats: 4)), "4 chats running")
    }

    func testAnOfflineComputerSaysWhenItWasLastSeen() {
        let listed = computers([
            row("studio", "Studio Mac", status: .offline, lastConnected: now.addingTimeInterval(-2 * 60 * 60)),
            row("old", "Old Mac", status: .offline),
        ], activity: ["studio": .init(runningBots: 2, runningChats: 1)])
        XCTAssertTrue(listed[0].status.hasPrefix("Offline · last seen "), listed[0].status)
        XCTAssertFalse(listed[0].status.contains("running"), "An offline computer runs nothing the phone can see")
        XCTAssertEqual(listed[1].status, "Offline")
        XCTAssertEqual(listed.map(\.tone), [.neutral, .neutral])
        // Offline can still be chosen: new work starts there once it's back.
        XCTAssertTrue(listed.allSatisfy(\.canBeChosen))
    }

    func testAComputerThatMustBePairedAgainCantBeChosen() {
        let listed = computers([
            row("gone", "Gone Mac", status: .revoked),
            row("lost", "Lost Mac", status: .needsPairing),
            row("waking", "Waking Mac", status: .connecting),
        ])
        XCTAssertEqual(listed.map(\.status), ["Access revoked", "Needs pairing", "Connecting…"])
        XCTAssertEqual(listed.map(\.tone), [.danger, .warning, .warning])
        XCTAssertEqual(listed.map(\.canBeChosen), [false, false, true])
    }

    /// The demo fleet's hints name a sleeping server and a Bot computer that
    /// is off, but only while the phone can't reach them.
    func testAHintNeverHidesAComputerThatAnswers() {
        let hints: [String: AidenRunOnHint] = [
            "build": AidenRunOnHint(kind: .server, power: .asleep),
            "relay": AidenRunOnHint(kind: .botComputer, power: .off),
        ]
        let away = computers([
            row("build", "Build Server", status: .offline, lastConnected: now.addingTimeInterval(-600)),
            row("relay", "Relay's computer", status: .offline),
        ], hints: hints)
        XCTAssertEqual(away.map(\.status), ["Asleep", "Bot computer · off"])
        XCTAssertEqual(away.map(\.tone), [.warning, .neutral])
        XCTAssertEqual(away[0].systemImage, AidenMachineSymbol.server.systemName)
        XCTAssertNotEqual(away[1].systemImage, AidenMachineSymbol.desktop.systemName)

        let back = computers([
            row("build", "Build Server"),
            row("relay", "Relay's computer"),
        ], activity: ["relay": .init(runningBots: 1, runningChats: 0)], hints: hints)
        XCTAssertEqual(back.map(\.power), [.online, .online])
        XCTAssertEqual(back.map(\.status), ["Online", "Bot computer · online · 1 Bot running"])
        XCTAssertEqual(back.map(\.tone), [.success, .success])
    }

    /// A choice shows at once, before the coordinator has moved.
    func testAPendingChoiceIsTheOnlySelectedComputer() {
        let rows = [row("studio", "Studio Mac", selected: true), row("laptop", "Laptop")]
        XCTAssertEqual(computers(rows).filter(\.isSelected).map(\.id), ["studio"])
        XCTAssertEqual(computers(rows, selection: "laptop").filter(\.isSelected).map(\.id), ["laptop"])
    }

    func testOnlyADemoLaunchHintsAtWhatAComputerIs() {
        XCTAssertEqual(AidenRunOnResolver.launchHints(arguments: ["AidenOnTheGo"]), [:])
        let demo = AidenRunOnResolver.launchHints(arguments: ["AidenOnTheGo", "-AidenDemoScenario", "fleet"])
        XCTAssertEqual(demo["build"], AidenRunOnHint(kind: .server, power: .asleep))
        XCTAssertEqual(demo["relay-computer"], AidenRunOnHint(kind: .botComputer, power: .off))
        XCTAssertEqual(demo["studio"]?.power, nil)
        // `four` has a Build Box Mac under the same id; it is no server.
        XCTAssertEqual(AidenRunOnResolver.launchHints(arguments: ["AidenOnTheGo", "-AidenDemoScenario", "four"]), [:])
    }

    func testAComputersSpokenLabelCarriesItsStatus() {
        let listed = computers([row("studio", "Studio Mac")], activity: ["studio": .init(runningBots: 3)])
        XCTAssertEqual(listed.first?.accessibilityLabel, "Studio Mac, Online · 3 Bots running")
    }
}

/// When a search result last changed, as its row's trailing time says it.
final class AidenSearchTimeTests: XCTestCase {
    private var calendar: Calendar {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(identifier: "UTC")!
        calendar.locale = Locale(identifier: "en_US_POSIX")
        return calendar
    }

    /// Thursday 13 August 2026, 12:00 UTC.
    private let now = Date(timeIntervalSince1970: 1_786_622_400)

    private func text(_ secondsAgo: TimeInterval) -> String {
        AidenSearchTime.text(for: now.addingTimeInterval(-secondsAgo), now: now, calendar: calendar)
    }

    func testRecentResultsReadAsAnAge() {
        XCTAssertEqual(text(30), "<1m")
        XCTAssertEqual(text(5 * 60), "5m")
        XCTAssertEqual(text(3 * 60 * 60), "3h")
    }

    func testThisWeekReadsAsAWeekday() {
        XCTAssertEqual(text(2 * 24 * 60 * 60), "Tue")
        XCTAssertEqual(text(6 * 24 * 60 * 60), "Fri")
    }

    func testOlderResultsReadAsADate() {
        XCTAssertEqual(text(30 * 24 * 60 * 60), "Jul 14")
        let lastYear = text(400 * 24 * 60 * 60)
        XCTAssertTrue(lastYear.contains("2025"), lastYear)
    }
}
#endif
