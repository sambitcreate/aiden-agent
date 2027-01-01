import XCTest
@testable import AidenOnTheGo

/// Home's sections, the one line about its computers, and the rows that wait
/// while a finger is on the list.
final class AidenHomeSectionsTests: XCTestCase {
    private let now = Date(timeIntervalSince1970: 1_793_000_000)

    private func ago(_ minutes: Double) -> Date { now.addingTimeInterval(-minutes * 60) }

    private func chat(
        _ id: String,
        minutesAgo: Double = 5,
        rowState: AidenChatRowState? = nil,
        unread: Bool = false,
        failed: Bool = false,
        inbox: AidenChatInboxSignals = AidenChatInboxSignals()
    ) -> AidenChatSummary {
        AidenChatSummary(
            id: id, workspaceId: "app", title: id, titlePending: false,
            createdAt: ago(minutesAgo + 1), updatedAt: ago(minutesAgo), revision: "rev-\(id)",
            activity: rowState == nil ? .idle : .active, rowState: rowState, unread: unread || failed, lastRunFailed: failed, inbox: inbox
        )
    }

    private func approval(_ id: String, waiting: Double) -> AidenChatSummary {
        chat(id, minutesAgo: 1, rowState: .needsApproval, inbox: AidenChatInboxSignals(attentionSince: ago(waiting)))
    }

    private func question(_ id: String, waiting: Double) -> AidenChatSummary {
        chat(id, minutesAgo: 1, rowState: .needsInput, inbox: AidenChatInboxSignals(attentionSince: ago(waiting)))
    }

    private func running(_ id: String, started: Double) -> AidenChatSummary {
        chat(id, minutesAgo: 1, rowState: .working, inbox: AidenChatInboxSignals(runStartedAt: ago(started)))
    }

    private func bot(_ id: String, state: String = "idle", issues: Int? = nil) -> AidenBotSummary {
        let formatter = ISO8601DateFormatter()
        var object: [String: Any] = [
            "id": id, "name": id.capitalized, "purpose": "", "health": "ready", "sessionState": state,
            "avatar": ["semantic": ["version": 1, "shape": "orb", "color": "rose"]],
            "createdAt": formatter.string(from: ago(90)), "updatedAt": formatter.string(from: ago(30)),
            "revision": "bot_revision_\(id)",
        ]
        if let issues { object["issueCount"] = issues }
        return try! JSONDecoder().decode(AidenBotSummary.self, from: JSONSerialization.data(withJSONObject: object))
    }

    private func news(_ bot: AidenBotSummary, _ status: AidenHomeDigest.Row.Status, _ title: String, minutesAgo: Double, on host: String = "studio") -> AidenHomeDigest.Row {
        AidenHomeDigest.Row(instanceId: host, bot: bot, status: status, title: title, preview: "", date: ago(minutesAgo))
    }

    private func snapshot(_ chats: [AidenChatSummary], on host: String = "studio", bots: [AidenBotSummary] = [], online: Bool = true) -> AidenHostInboxSnapshot {
        AidenHostInboxSnapshot(
            instanceId: host, deviceId: "phone", chats: chats, workspaceNames: ["app": "Aiden Agent"],
            isOnline: online, isBlocked: false, fetchedAt: now, bots: bots
        )
    }

    private func id(_ object: String, on host: String = "studio") -> AidenHostObjectID {
        AidenHostObjectID(instanceId: host, deviceId: "phone", objectId: object)
    }

    private func make(
        _ snapshots: [AidenHostInboxSnapshot],
        computers: [String: String] = [:],
        news: [AidenHomeDigest.Row] = [],
        answered: Set<AidenHostObjectID> = [],
        recentLimit: Int? = AidenHomeSections.recentLimit
    ) -> AidenHomeSections {
        AidenHomeSections.make(
            inbox: AidenUnifiedInbox.make(snapshots: snapshots, filter: .all, hiddenMachines: [], openChat: nil, now: now),
            snapshots: Dictionary(uniqueKeysWithValues: snapshots.map { ($0.instanceId, $0) }),
            hiddenMachines: [],
            computers: computers,
            digest: AidenHomeDigest(rows: news),
            answered: answered,
            recentLimit: recentLimit,
            now: now
        )
    }

    /// Each section as "needsYou: a, b, +2".
    private func outline(_ sections: AidenHomeSections) -> [String] {
        var lines: [String] = []
        for item in sections.items {
            switch (item.id, item.content) {
            case (.heading(let section), _): lines.append("\(section):")
            case (_, .row(let row)): lines[lines.count - 1] += " \(row.title)"
            case (.more(.recent), .more(0)) where lines.last?.hasPrefix("recent") != true: lines.append("all chats")
            case (_, .more(let count)): lines[lines.count - 1] += " +\(count)"
            default: XCTFail("unexpected item \(item)")
            }
        }
        return lines
    }

    private func row(_ object: String, in sections: AidenHomeSections, on host: String = "studio") -> AidenHomeRow? {
        sections.items.lazy.compactMap { item -> AidenHomeRow? in
            guard item.id == .chat(self.id(object, on: host)) || item.id == .bot(self.id(object, on: host)),
                  case .row(let row) = item.content else { return nil }
            return row
        }.first
    }

    // MARK: Sections

    func testEachChatIsListedOnceWhereItMattersMost() {
        let sections = make([snapshot([
            approval("approve", waiting: 5), question("ask", waiting: 30), running("run", started: 40),
            chat("old", minutesAgo: 90), chat("new", minutesAgo: 10),
        ])])
        XCTAssertEqual(outline(sections), ["needsYou: approve ask", "running: run", "recent: new old +0"])
    }

    func testEveryRowNamesItsComputerWhenThereAreSeveral() {
        let courier = bot("courier", state: "running")
        let scout = bot("scout")
        let snapshots = [
            snapshot([approval("approve", waiting: 5), chat("idle")], bots: [scout]),
            snapshot([running("run", started: 4)], on: "laptop", bots: [courier]),
        ]
        let named = make(
            snapshots, computers: ["studio": "Studio Mac", "laptop": "Laptop"],
            news: [news(scout, .update, "Read the news", minutesAgo: 3)]
        )
        XCTAssertEqual(row("approve", in: named)?.detail, "Aiden Agent · Studio Mac")
        XCTAssertEqual(row("run", in: named, on: "laptop")?.detail, "Laptop")
        XCTAssertEqual(row("courier", in: named, on: "laptop")?.detail, "Laptop")
        XCTAssertEqual(row("idle", in: named)?.detail, "Studio Mac")
        XCTAssertEqual(row("scout", in: named)?.detail, "Read the news · Studio Mac")
        XCTAssertNil(row("idle", in: make(snapshots))?.detail)
    }

    func testBotsThatShareANameSayWhichComputerTheyAreOn() {
        let bots = [("studio", "scout"), ("laptop", "scout"), ("studio", "courier")]
            .map { AidenHomeDigest.BotEntry(instanceId: $0.0, bot: bot($0.1)) }
        let names = ["studio": "Studio Mac", "laptop": "Laptop"]
        XCTAssertEqual(
            bots.map { AidenHomeBotRoster.words(for: $0, among: bots, computers: names) },
            [["Scout", "Studio Mac"], ["Scout", "Laptop"], ["Courier"]]
        )
    }

    func testAnEmptySectionHasNoHeading() {
        XCTAssertEqual(outline(make([snapshot([chat("one")])])), ["recent: one +0"])
        XCTAssertEqual(make([snapshot([])]).items, [])
    }

    func testWhatDoesntFitIsCountedAndNeverRepeatedUnderRecent() {
        let waiting = (1...5).map { approval("wait\($0)", waiting: Double(60 - $0)) }
        let working = (1...4).map { running("run\($0)", started: Double(60 - $0)) }
        let idle = (1...15).map { chat("chat\($0)", minutesAgo: Double($0 * 10)) }
        let sections = make([snapshot(waiting + working + idle)])
        XCTAssertEqual(outline(sections), [
            "needsYou: wait1 wait2 wait3 +2",
            "running: run1 run2 +2",
            "recent: " + (1...12).map { "chat\($0)" }.joined(separator: " ") + " +3",
        ])
    }

    func testBesideAChatRecentIsTheWholeList() {
        let sections = make([snapshot((1...15).map { chat("chat\($0)", minutesAgo: Double($0)) })], recentLimit: nil)
        XCTAssertEqual(outline(sections), ["recent: " + (1...15).map { "chat\($0)" }.joined(separator: " ")])
    }

    /// The list animates a row by its id: the same id in a new place moves.
    func testARowKeepsItsIdAsItChangesSection() throws {
        func sectionOf(_ object: String, _ sections: AidenHomeSections) -> AidenHomeSection? {
            var current: AidenHomeSection?
            for item in sections.items {
                if case .heading(let section) = item.id { current = section }
                if item.id == .chat(id(object)) { return current }
            }
            return nil
        }
        XCTAssertEqual(sectionOf("a", make([snapshot([approval("a", waiting: 3)])])), .needsYou)
        XCTAssertEqual(sectionOf("a", make([snapshot([running("a", started: 3)])])), .running)
        XCTAssertEqual(sectionOf("a", make([snapshot([chat("a")])])), .recent)
    }

    func testAChatAnsweredHereGoesStraightToRunning() {
        let sections = make([snapshot([approval("a", waiting: 3), approval("b", waiting: 2)])], answered: [id("a")])
        XCTAssertEqual(outline(sections), ["needsYou: b", "running: a", "all chats"])
    }

    func testWhatARowSays() throws {
        let sections = make([snapshot([
            approval("approve", waiting: 5), question("ask", waiting: 7), chat("broke", minutesAgo: 9, failed: true),
            running("run", started: 40), chat("read", minutesAgo: 50), chat("news", minutesAgo: 60, unread: true),
        ])])
        let approve = try XCTUnwrap(row("approve", in: sections))
        XCTAssertEqual(approve.status, AidenRowStatus("Needs approval", tone: .warning))
        XCTAssertEqual(approve.detail, "Aiden Agent")
        XCTAssertEqual(approve.time, .since(ago(5)))
        XCTAssertEqual(row("ask", in: sections)?.status, AidenRowStatus("Has a question", tone: .warning))
        XCTAssertEqual(row("broke", in: sections)?.status, AidenRowStatus("Failed", tone: .danger))
        let run = try XCTUnwrap(row("run", in: sections))
        XCTAssertEqual(run.time, .started(ago(40)))
        XCTAssertNil(run.status, "The heading already says it's running")
        XCTAssertNil(run.detail)
        let read = try XCTUnwrap(row("read", in: sections))
        XCTAssertNil(read.status)
        XCTAssertNil(read.detail)
        XCTAssertFalse(read.isUnread)
        XCTAssertEqual(row("news", in: sections)?.isUnread, true)
    }

    // MARK: Bots

    func testABotsNewestRunSitsAmongTheChatsByDate() throws {
        let (scout, ada) = (bot("scout"), bot("ada"))
        let sections = make(
            [snapshot([chat("first", minutesAgo: 10), chat("last", minutesAgo: 60)], bots: [scout, ada])],
            news: [news(scout, .failed, "Morning brief", minutesAgo: 20), news(ada, .update, "Weekly sweep", minutesAgo: 40)]
        )
        XCTAssertEqual(outline(sections), ["recent: first Scout Ada last +0"])
        let failed = try XCTUnwrap(row("scout", in: sections))
        XCTAssertEqual(failed.status, AidenRowStatus("Failed", tone: .danger))
        XCTAssertEqual(failed.detail, "Morning brief")
        XCTAssertEqual(row("ada", in: sections)?.detail, "Weekly sweep")
        XCTAssertNil(row("ada", in: sections)?.status)
    }

    func testABotThatNeedsYouOrWorksIsListedOnlyThere() throws {
        let (stuck, busy) = (bot("stuck", issues: 2), bot("busy", state: "running"))
        let sections = make(
            [snapshot([chat("chat")], bots: [stuck, busy])],
            news: [news(stuck, .needsYou, "Approve the deploy", minutesAgo: 3), news(busy, .working, "Working", minutesAgo: 1)]
        )
        XCTAssertEqual(outline(sections), ["needsYou: Stuck", "running: Busy", "recent: chat +0"])
        let row = try XCTUnwrap(row("stuck", in: sections))
        XCTAssertEqual(row.status, AidenRowStatus("2 things need you", tone: .warning))
        XCTAssertEqual(row.detail, "Approve the deploy")
        XCTAssertEqual(self.row("busy", in: sections)?.workingBot?.id, "busy")
    }

    // MARK: A computer that's away

    func testAnAwayComputersChatsNeedNobodyAndSayWhatTheyWere() throws {
        let sections = make([
            snapshot([chat("here")]),
            snapshot([approval("wait", waiting: 20), running("run", started: 30), chat("idle", minutesAgo: 90)], on: "laptop", online: false),
        ])
        XCTAssertEqual(outline(sections), ["recent: run wait here idle +0"])
        let wait = try XCTUnwrap(row("wait", in: sections, on: "laptop"))
        XCTAssertEqual(wait.status, AidenRowStatus("Needed approval", tone: .neutral))
        XCTAssertEqual(wait.detail, "Aiden Agent · Offline")
        XCTAssertTrue(wait.isDimmed)
        XCTAssertEqual(row("run", in: sections, on: "laptop")?.status?.text, "Last seen running")
        XCTAssertEqual(row("idle", in: sections, on: "laptop")?.detail, "Offline")
        XCTAssertEqual(row("here", in: sections)?.isDimmed, false)
    }

    func testWithEveryComputerAwayTheRowsDontEachSayIt() throws {
        let sections = make([snapshot([approval("wait", waiting: 20), chat("idle", minutesAgo: 90)], online: false)])
        XCTAssertEqual(row("wait", in: sections)?.detail, "Aiden Agent")
        XCTAssertEqual(row("wait", in: sections)?.isDimmed, false)
        XCTAssertNil(try XCTUnwrap(row("idle", in: sections)).detail)
    }

    func testTheSameChatOnTwoComputersIsTwoRows() {
        let sections = make([snapshot([chat("same")]), snapshot([chat("same")], on: "laptop")])
        XCTAssertEqual(Set(sections.items.map(\.id)).count, sections.items.count)
        XCTAssertEqual(outline(sections), ["recent: same same +0"])
    }

    // MARK: All chats

    func testAllChatsGroupsByTheDayOnThisPhone() throws {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(identifier: "UTC")!
        calendar.locale = Locale(identifier: "en_US")
        let noon = Date(timeIntervalSince1970: 1_798_804_800) // 1 January 2027, 12:00
        func entry(_ id: String, hoursAgo: Double, online: Bool = true) -> AidenChatListEntry {
            let date = noon.addingTimeInterval(-hoursAgo * 3600)
            let chat = AidenChatSummary(
                id: id, workspaceId: "app", title: id, titlePending: false, createdAt: date, updatedAt: date,
                revision: id, activity: .idle, rowState: nil, unread: false
            )
            return AidenChatListEntry(id: self.id(id), chat: chat, isOnline: online, workspaceName: "Aiden Agent")
        }
        let chats = AidenAllChats.make(
            entries: [entry("ahead", hoursAgo: -14), entry("noon", hoursAgo: 1), entry("late", hoursAgo: 13, online: false),
                      entry("older", hoursAgo: 50)],
            computers: ["studio": "Studio Mac"], now: noon, calendar: calendar
        )
        XCTAssertEqual(chats.days.map(\.title), ["Today", "Yesterday", "December 30, 2026"])
        XCTAssertEqual(chats.days.map { $0.rows.map(\.row.title) }, [["ahead", "noon"], ["late"], ["older"]])
        XCTAssertEqual(chats.days[0].rows[1].row.detail, "Aiden Agent · Studio Mac")
        XCTAssertEqual(chats.days[1].rows[0].row.detail, "Aiden Agent · Studio Mac · Offline")

        let yesterday = try XCTUnwrap(chats.days[1].rows[0].row.time?.date)
        XCTAssertEqual(
            AidenRowTime.underDay(yesterday, now: noon, calendar: calendar).text.replacing("\u{202F}", with: " "), "11:00 PM",
            "The heading already says which day"
        )
        XCTAssertEqual(AidenRowTime.underDay(noon.addingTimeInterval(-3600), now: noon, calendar: calendar).text, "1h")
    }

    // MARK: The one line

    private func line(
        _ machines: [AidenHomeStatusLine.Machine],
        hasChats: Bool = true,
        listState: AidenInboxListState = .rows,
        chatsFailed: Bool = false,
        botNewsFailed: Bool = false,
        isExplained: Bool = false
    ) -> AidenHomeStatusLine? {
        .resolve(machines: machines, hasChats: hasChats, listState: listState, chatsFailed: chatsFailed,
                 botNewsFailed: botNewsFailed, isExplained: isExplained)
    }

    func testHomeSaysNothingWhileAllIsWell() {
        XCTAssertNil(line([.init(name: "Studio Mac", isOffline: false)]))
        XCTAssertNil(line([], hasChats: false, listState: .noChats))
    }

    func testHomeSaysWhichComputersAreAway() {
        let studio = AidenHomeStatusLine.Machine(name: "Studio Mac", isOffline: false)
        let laptop = AidenHomeStatusLine.Machine(name: "Laptop", isOffline: true)
        let mini = AidenHomeStatusLine.Machine(name: "Mini", isOffline: true)
        XCTAssertEqual(line([studio, laptop]), .init(text: "Laptop is offline.", action: .tryAgain))
        XCTAssertEqual(line([studio, laptop, mini])?.text, "2 computers are offline.")
        XCTAssertEqual(line([laptop, mini])?.text, "Can’t reach your computers. Showing chats saved here.")
        XCTAssertEqual(line([laptop])?.text, "Can’t reach Laptop. Showing chats saved here.")
        XCTAssertEqual(line([laptop], hasChats: false)?.text, "Can’t reach Laptop.")
    }

    func testHomeTakesTheButtonAwayWhileItTries() {
        let trying = AidenHomeStatusLine.Machine(name: "Laptop", isOffline: true, isReconnecting: true)
        XCTAssertEqual(line([trying])?.action, .trying)
    }

    func testOneLineNamesTheWorstThing() {
        let studio = AidenHomeStatusLine.Machine(name: "Studio Mac", isOffline: false)
        let laptop = AidenHomeStatusLine.Machine(name: "Laptop", isOffline: true)
        XCTAssertEqual(line([studio, laptop], chatsFailed: true, botNewsFailed: true)?.text, "Laptop is offline.")
        XCTAssertEqual(line([studio], chatsFailed: true, botNewsFailed: true)?.text, "Couldn’t refresh your chats.")
        XCTAssertEqual(line([studio], botNewsFailed: true)?.text, "Couldn’t get news from your Bots.")
        XCTAssertEqual(line([studio], hasChats: false, listState: .failed("no"))?.text, "Couldn’t get your chats.")
        XCTAssertNil(line([laptop], isExplained: true), "The recovery banner already says it")
    }

    func testSetupSaysOnlyWhatIsTrue() {
        func text(_ computers: [String], bot: Bool = false, workspace: Bool = false, field: Bool = true) -> String? {
            AidenHomeSetup.resolve(computers: computers, makesBot: bot, addsWorkspace: workspace, hasField: field)?.text
        }
        XCTAssertNil(text([]))
        XCTAssertEqual(text(["Studio Mac"], bot: true), "Studio Mac is connected. Ask for anything below, or set something up first.")
        XCTAssertEqual(text(["Studio Mac"]), "Studio Mac is connected. Ask for anything below.", "Nothing to set up")
        XCTAssertEqual(text(["Studio Mac", "Laptop"], workspace: true, field: false), "Your computers are connected.")
    }

    // MARK: Rows under a finger

    func testRowsWaitForTheFingerAndTheScroll() {
        var rows = AidenHeldRows(["a", "b"])
        rows.set(.touch, true)
        rows.offer(["b", "a"])
        XCTAssertEqual(rows.shown, ["a", "b"])
        rows.set(.scroll, true)
        rows.set(.touch, false)
        rows.offer(["c", "b", "a"])
        XCTAssertEqual(rows.shown, ["a", "b"], "The list still moves")
        rows.set(.scroll, false)
        XCTAssertEqual(rows.shown, ["c", "b", "a"], "Only the newest is kept")
        rows.offer(["c"])
        XCTAssertEqual(rows.shown, ["c"])
    }
}
