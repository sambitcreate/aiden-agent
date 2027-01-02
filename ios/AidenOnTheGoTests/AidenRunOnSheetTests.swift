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
            XCTAssertEqual(
                listed.map(\.status),
                [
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
            let listed = computers(
                [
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
            let excluded = AidenRunOnResolver.launchExclusions(arguments: [
                "AidenOnTheGo", "-AidenDemoScenario", "fleet",
            ])
            let listed = computers(fleet, excluding: excluded)

            XCTAssertEqual(listed.map(\.name), ["Studio Mac", "Laptop", "Build Server"])
            XCTAssertEqual(listed.map(\.status), ["Online", "Online", "Offline"])
            XCTAssertEqual(listed.filter(\.isSelected).map(\.id), ["studio"])
            XCTAssertFalse(listed.contains { $0.status.localizedCaseInsensitiveContains("asleep") })
        }

        /// Only the fleet pairs a Bot computer; every other launch lists them all.
        func testOutsideTheFleetEveryComputerIsListed() {
            XCTAssertEqual(AidenRunOnResolver.launchExclusions(arguments: ["AidenOnTheGo"]), [])
            XCTAssertEqual(
                AidenRunOnResolver.launchExclusions(arguments: ["AidenOnTheGo", "-AidenDemoScenario", "four"]), [])
        }

        /// A computer that says what it is (revision 71) names its platform on its
        /// row when it isn't a Mac running the app, and `aiden serve` draws the
        /// server glyph and says so to VoiceOver; one that doesn't say gets no label.
        func testAServerOrLinuxComputerSaysWhatItIs() {
            let listed = computers(
                [
                    row("build", "Build Server", host: AidenServerHost(platform: .linux, kind: .server)),
                    row("mini", "Mini", host: AidenServerHost(platform: .darwin, kind: .server)),
                    row("box", "Box", host: AidenServerHost(platform: .other, kind: .server)),
                    row("desk", "Desk", host: AidenServerHost(platform: .linux, kind: .desktop)),
                    row("studio", "Studio Mac", host: AidenServerHost(platform: .darwin, kind: .desktop)),
                    row("old", "Old Mac"),
                ], activity: ["build": .init(runningBots: 1)])
            XCTAssertEqual(
                listed.map(\.status),
                [
                    "Linux · Online · 1 Bot running",
                    "Mac · Online",
                    "Online",
                    "Linux · Online",
                    "Online",
                    "Online",
                ])
            XCTAssertEqual(
                listed.map(\.serverSystemImage), ["server.rack", "server.rack", "server.rack", nil, nil, nil])
            XCTAssertEqual(
                listed.first?.accessibilityLabel, "Build Server, Aiden Server, Linux · Online · 1 Bot running")
            XCTAssertEqual(listed[3].accessibilityLabel, "Desk, Linux · Online")
        }

        func testAComputersSpokenLabelCarriesItsStatus() {
            let listed = computers([row("studio", "Studio Mac")], activity: ["studio": .init(runningBots: 3)])
            XCTAssertEqual(listed.first?.accessibilityLabel, "Studio Mac, Online · 3 Bots running")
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

        /// VoiceOver hears the offline state the row shows, for Bots as for chats.
        func testABotResultOnAComputerThatsDownSaysSoAloud() {
            let down = AidenSearchRowDetail.botLabel(
                name: "Scout", machine: "Laptop", matchedConversation: true, isOnline: false)
            let up = AidenSearchRowDetail.botLabel(
                name: "Scout", machine: "Laptop", matchedConversation: false, isOnline: true)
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
