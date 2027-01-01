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
        kind: AidenMachineKind = .imac,
        selected: Bool = false,
        lastConnected: Date? = nil,
        host: AidenServerHost? = nil
    ) -> AidenMachineRow {
        AidenMachineRow(
            id: id, ownName: name, name: name, identitySuffix: nil, kind: kind, finish: .blue,
            isHidden: false, isSelected: selected, status: status, isReconnecting: false,
            transport: "Local Network", lastConnectedAt: lastConnected, workspaceCount: 1, host: host
        )
    }

    private func computers(
        _ rows: [AidenMachineRow],
        activity: [String: AidenRunOnResolver.Activity] = [:],
        excluding excluded: Set<String> = []
    ) -> [AidenRunOnComputer] {
        AidenRunOnResolver.computers(rows: rows, activity: activity, excluding: excluded, now: now)
    }

    func testAnOnlineComputerSaysWhatIsRunningOnIt() {
        let listed = computers(
            [row("studio", "Studio Mac"), row("laptop", "Laptop", kind: .macbook), row("mini", "Mini")],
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
        XCTAssertEqual(listed[1].kind, .macbook)
        XCTAssertNil(listed[1].serverSystemImage, "A computer draws its own art, not a glyph")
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

    /// The phone can't tell a sleeping computer from one that's off, so the
    /// demo fleet's sleeping server reads as offline, like any unreachable
    /// computer. Its Bot computer is no place to start a chat and isn't listed.
    func testTheDemoFleetListsOnlyPlacesToRunAndNamesNoSleep() {
        let fleet = AidenDemoFleet.computers.map { computer in
            row(
                computer.id, computer.name,
                status: computer.power == .online ? .online : .offline,
                selected: computer.id == "studio"
            )
        }
        let excluded = AidenRunOnResolver.launchExclusions(arguments: ["AidenOnTheGo", "-AidenDemoScenario", "fleet"])
        let listed = computers(fleet, excluding: excluded)

        XCTAssertEqual(listed.map(\.name), ["Studio Mac", "Laptop", "Build Server"])
        XCTAssertEqual(listed.map(\.status), ["Online", "Online", "Offline"])
        XCTAssertEqual(listed.filter(\.isSelected).map(\.id), ["studio"])
        XCTAssertFalse(listed.contains { $0.status.localizedCaseInsensitiveContains("asleep") })
    }

    /// Only the fleet pairs a Bot computer; every other launch lists them all.
    func testOutsideTheFleetEveryComputerIsListed() {
        XCTAssertEqual(AidenRunOnResolver.launchExclusions(arguments: ["AidenOnTheGo"]), [])
        XCTAssertEqual(AidenRunOnResolver.launchExclusions(arguments: ["AidenOnTheGo", "-AidenDemoScenario", "four"]), [])
    }

    /// A computer that says what it is (revision 71) names its platform on its
    /// row when it isn't a Mac running the app, and `aiden serve` draws the
    /// server glyph and says so to VoiceOver; one that doesn't say gets no label.
    func testAServerOrLinuxComputerSaysWhatItIs() {
        let listed = computers([
            row("build", "Build Server", host: AidenServerHost(platform: .linux, kind: .server)),
            row("mini", "Mini", host: AidenServerHost(platform: .darwin, kind: .server)),
            row("box", "Box", host: AidenServerHost(platform: .other, kind: .server)),
            row("desk", "Desk", host: AidenServerHost(platform: .linux, kind: .desktop)),
            row("studio", "Studio Mac", host: AidenServerHost(platform: .darwin, kind: .desktop)),
            row("old", "Old Mac"),
        ], activity: ["build": .init(runningBots: 1)])
        XCTAssertEqual(listed.map(\.status), [
            "Linux · Online · 1 Bot running",
            "Mac · Online",
            "Online",
            "Linux · Online",
            "Online",
            "Online",
        ])
        XCTAssertEqual(listed.map(\.serverSystemImage), ["server.rack", "server.rack", "server.rack", nil, nil, nil])
        XCTAssertEqual(listed.first?.accessibilityLabel, "Build Server, Aiden Server, Linux · Online · 1 Bot running")
        XCTAssertEqual(listed[3].accessibilityLabel, "Desk, Linux · Online")
    }

    func testAComputersSpokenLabelCarriesItsStatus() {
        let listed = computers([row("studio", "Studio Mac")], activity: ["studio": .init(runningBots: 3)])
        XCTAssertEqual(listed.first?.accessibilityLabel, "Studio Mac, Online · 3 Bots running")
    }

    // MARK: Choosing one

    /// The sheet's side of a choice, with the tries to reach a computer held
    /// until the test answers them.
    @MainActor
    private final class Sheet {
        let choice = AidenRunOnChoice()
        var refusal: String?
        var down: Set<String> = []
        private(set) var defaults: [String] = []
        private(set) var closes = 0
        private(set) var droppedErrors = 0
        private(set) var tries: [String: CheckedContinuation<Bool, Never>] = [:]

        func choose(_ computer: AidenRunOnComputer) {
            choice.choose(computer, with: AidenRunOnChoice.Actions(
                makeDefault: { [self] computer in
                    if let refusal { return refusal }
                    defaults.append(computer.id)
                    return nil
                },
                isDown: { [self] in down.contains($0) },
                reach: { [self] id in await withCheckedContinuation { tries[id] = $0 } },
                dropConnectError: { [self] in droppedErrors += 1 },
                close: { [self] in closes += 1 }
            ))
        }

        func answer(_ id: String, _ answered: Bool) async {
            tries.removeValue(forKey: id)?.resume(returning: answered)
            for _ in 0..<20 { await Task.yield() }
        }

        func waitForATry(of id: String) async {
            for _ in 0..<200 where tries[id] == nil { await Task.yield() }
        }
    }

    @MainActor
    func testChoosingAComputerThatIsUpClosesTheSheet() {
        let sheet = Sheet()
        sheet.choose(computers([row("studio", "Studio Mac")])[0])
        XCTAssertEqual(sheet.defaults, ["studio"])
        XCTAssertEqual(sheet.closes, 1)
        XCTAssertNil(sheet.choice.failure)
    }

    @MainActor
    func testAChoiceThatCantBeSavedStaysAndSaysWhy() {
        let sheet = Sheet()
        sheet.refusal = "Couldn’t switch."
        let studio = computers([row("studio", "Studio Mac")])[0]
        sheet.choose(studio)
        XCTAssertEqual(sheet.closes, 0)
        XCTAssertEqual(sheet.choice.failure, "Couldn’t switch.")

        sheet.refusal = nil
        sheet.choose(studio)
        XCTAssertNil(sheet.choice.failure)
        XCTAssertEqual(sheet.closes, 1)
    }

    @MainActor
    func testAComputerThatIsDownIsTriedBeforeTheSheetCloses() async {
        for answered in [true, false] {
            let sheet = Sheet()
            sheet.down = ["studio"]
            sheet.choose(computers([row("studio", "Studio Mac", status: .offline)])[0])
            await sheet.waitForATry(of: "studio")
            XCTAssertEqual(sheet.defaults, ["studio"], "New work starts there either way")
            XCTAssertEqual(sheet.closes, 0)

            await sheet.answer("studio", answered)
            XCTAssertEqual(sheet.closes, answered ? 1 : 0)
            XCTAssertEqual(sheet.droppedErrors, answered ? 0 : 1)
            XCTAssertEqual(
                sheet.choice.failure,
                answered ? nil : "Studio Mac didn’t answer. New work still starts there once it’s back."
            )
        }
    }

    @MainActor
    func testAnOlderChoicesAnswerSaysNothingAboutANewerOne() async {
        let sheet = Sheet()
        sheet.down = ["studio", "mini"]
        let listed = computers([row("studio", "Studio Mac", status: .offline), row("mini", "Mini", status: .offline)])
        sheet.choose(listed[0])
        await sheet.waitForATry(of: "studio")
        sheet.choose(listed[1])
        await sheet.waitForATry(of: "mini")

        await sheet.answer("studio", false)
        XCTAssertNil(sheet.choice.failure)
        await sheet.answer("mini", false)
        XCTAssertEqual(sheet.choice.failure, "Mini didn’t answer. New work still starts there once it’s back.")
    }

    @MainActor
    func testClosingTheSheetEndsTheTry() async {
        let sheet = Sheet()
        sheet.down = ["studio"]
        sheet.choose(computers([row("studio", "Studio Mac", status: .offline)])[0])
        await sheet.waitForATry(of: "studio")
        sheet.choice.closed()
        await sheet.answer("studio", true)
        XCTAssertEqual(sheet.closes, 0, "It has already closed")
        XCTAssertNil(sheet.choice.failure)
    }

    @MainActor
    func testEveryMoveOfAChoice() {
        typealias Choice = AidenRunOnChoiceMachine
        func choice(_ events: Choice.Event...) -> Choice {
            var machine = Choice()
            for event in events { _ = machine.handle(event) }
            return machine
        }
        let moves: [(from: Choice, event: Choice.Event, state: Choice.State, effects: [Choice.Effect])] = [
            (choice(.chose), .moved(isDown: false), .idle, [.close]),
            (choice(.chose), .moved(isDown: true), .reaching(1), [.reach(1)]),
            (choice(.chose), .couldNotMove("No."), .failed("No."), []),
            (choice(.chose, .moved(isDown: true)), .chose, .idle, [.stopReaching]),
            (choice(.chose, .moved(isDown: true)), .reached(1), .idle, [.close]),
            (choice(.chose, .moved(isDown: true)), .reached(7), .reaching(1), []),
            (choice(.chose, .moved(isDown: true)), .noAnswer(1, "Away."), .failed("Away."), []),
            (choice(.chose, .moved(isDown: true)), .noAnswer(7, "Away."), .reaching(1), []),
            (choice(.chose, .moved(isDown: true)), .closed, .idle, [.stopReaching]),
            (choice(.chose, .couldNotMove("No.")), .chose, .idle, []),
            (choice(.chose, .couldNotMove("No.")), .closed, .idle, []),
        ]
        for (from, event, state, effects) in moves {
            var machine = from
            XCTAssertEqual(machine.handle(event), effects, "\(event) from \(from.state)")
            XCTAssertEqual(machine.state, state, "\(event) from \(from.state)")
        }

        _ = AidenMachineTrace.take(from: Choice.self)
        var failed = choice(.chose, .couldNotMove("No."))
        XCTAssertEqual(failed.handle(.moved(isDown: false)), [])
        XCTAssertEqual(AidenMachineTrace.take(from: Choice.self).map(\.event), ["moved"])
    }
}

/// The line under a search result's title, which tells two results with the
/// same title apart.
final class AidenSearchRowDetailTests: XCTestCase {
    func testOneComputerThatIsUpShowsTheBareTitle() {
        XCTAssertNil(AidenSearchRowDetail.text(machine: nil, isOnline: true))
    }

    func testSeveralComputersNameTheResultsOwn() {
        XCTAssertEqual(AidenSearchRowDetail.text(machine: "Studio Mac", isOnline: true), "Studio Mac")
        XCTAssertEqual(AidenSearchRowDetail.text(machine: "Laptop", isOnline: false), "Laptop · offline")
    }

    func testAResultThatCantBeReachedSaysSoEvenOnOneComputer() {
        XCTAssertEqual(AidenSearchRowDetail.text(machine: nil, isOnline: false), "Offline")
    }

    func testWorkspaceLeadsBeforeComputerAndOfflineState() {
        XCTAssertEqual(
            AidenSearchRowDetail.text(workspace: "Aiden Agent", machine: "Studio Mac", isOnline: true),
            "Aiden Agent · Studio Mac"
        )
        XCTAssertEqual(
            AidenSearchRowDetail.text(workspace: "Aiden Agent", machine: nil, isOnline: true),
            "Aiden Agent"
        )
        XCTAssertEqual(
            AidenSearchRowDetail.text(workspace: "Aiden Agent", machine: "Laptop", isOnline: false),
            "Aiden Agent · Laptop · offline"
        )
        XCTAssertEqual(
            AidenSearchRowDetail.text(workspace: "Aiden Agent", machine: nil, isOnline: false),
            "Aiden Agent · offline"
        )
        XCTAssertNil(AidenSearchRowDetail.text(workspace: "  ", machine: nil, isOnline: true))
    }

    /// VoiceOver hears the offline state the row shows, for Bots as for chats.
    func testABotResultOnAComputerThatsDownSaysSoAloud() {
        let down = AidenSearchRowDetail.botLabel(name: "Scout", machine: "Laptop", matchedConversation: true, isOnline: false)
        let up = AidenSearchRowDetail.botLabel(name: "Scout", machine: "Laptop", matchedConversation: false, isOnline: true)
        XCTAssertTrue(down.hasSuffix("offline"))
        XCTAssertTrue(down.contains("Laptop"))
        XCTAssertFalse(up.localizedCaseInsensitiveContains("offline"))
        XCTAssertTrue(up.contains("Laptop"))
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
