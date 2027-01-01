import XCTest
@testable import AidenOnTheGo

/// The Inbox's segments (Figma 07): All is the Inbox as it was, Needs you is
/// only what waits on the person, and Done lists what they marked Done.
final class AidenInboxSegmentTests: XCTestCase {
    private let now = Date(timeIntervalSince1970: 1_787_100_000)

    private func ago(_ minutes: Double) -> Date { now.addingTimeInterval(-minutes * 60) }

    private func chat(
        _ id: String,
        minutesAgo: Double = 5,
        rowState: AidenChatRowState? = nil,
        activity: AidenChatSummaryActivity = .idle,
        unread: Bool = false,
        title: String? = nil,
        inbox: AidenChatInboxSignals = AidenChatInboxSignals()
    ) -> AidenChatSummary {
        let updated = ago(minutesAgo)
        return AidenChatSummary(
            id: id,
            workspaceId: "default",
            title: title ?? id,
            titlePending: false,
            createdAt: updated.addingTimeInterval(-60),
            updatedAt: updated,
            revision: "rev-\(id)",
            activity: activity,
            rowState: rowState,
            unread: unread,
            inbox: inbox
        )
    }

    private func approval(_ id: String) -> AidenChatSummary {
        chat(id, minutesAgo: 1, rowState: .needsApproval, activity: .active, inbox: AidenChatInboxSignals(attentionSince: ago(2)))
    }

    private func done(_ id: String, minutesAgo: Double, replyMinutesAgo: Double? = nil, title: String? = nil) -> AidenChatSummary {
        chat(id, minutesAgo: minutesAgo, title: title, inbox: AidenChatInboxSignals(
            lastAssistantAt: replyMinutesAgo.map(ago),
            doneAt: ago(minutesAgo)
        ))
    }

    private func make(_ chats: [AidenChatSummary], searchText: String = "", supportsTriage: Bool = true) -> AidenUnifiedInbox {
        AidenUnifiedInbox.make(
            snapshots: [AidenHostInboxSnapshot(
                instanceId: "mac-a",
                deviceId: "phone",
                chats: chats,
                workspaceNames: ["default": "Project"],
                isOnline: true,
                isBlocked: false,
                fetchedAt: now,
                supportsTriage: supportsTriage
            )],
            filter: .all,
            hiddenMachines: [],
            openChat: nil,
            now: now,
            searchText: searchText,
            showAllEarlier: false
        )
    }

    private func ids(_ rows: [AidenUnifiedInboxRow]) -> [String] { rows.map(\.id.objectId) }

    private func layout(_ inbox: AidenUnifiedInbox, _ segment: AidenInboxSegment) -> [String] {
        inbox.sections(for: segment).map { "\($0.kind.rawValue):\(ids($0.rows).joined(separator: ","))" }
    }

    func testDoneListsChatsMarkedDoneNewestFirstAndNoOtherSegmentDoes() {
        let inbox = make([
            approval("ask"),
            chat("reply", minutesAgo: 3, unread: true),
            chat("recent", minutesAgo: 10),
            done("done-old", minutesAgo: 90),
            done("done-new", minutesAgo: 30),
        ])
        XCTAssertEqual(layout(inbox, .done), ["done:done-new,done-old"])
        XCTAssertEqual(layout(inbox, .needsYou), ["needsYou:ask"])
        XCTAssertEqual(layout(inbox, .all), ["needsYou:ask", "updates:reply", "earlier:recent"])
    }

    func testAReplyAfterDoneBringsTheChatBackOutOfDone() {
        let inbox = make([done("back", minutesAgo: 30, replyMinutesAgo: 5)])
        XCTAssertTrue(inbox.done.isEmpty)
        XCTAssertFalse(layout(inbox, .all).isEmpty, "The chat went nowhere")
    }

    func testAChatThatWaitsOnThePersonIsntDoneEvenIfItOnceWas() {
        var asking = approval("asking")
        asking.inbox.doneAt = ago(30)
        let inbox = make([asking])
        XCTAssertTrue(inbox.done.isEmpty)
        XCTAssertEqual(layout(inbox, .needsYou), ["needsYou:asking"])
    }

    func testSearchNarrowsDoneByTitle() {
        let inbox = make([
            done("a", minutesAgo: 30, title: "Flight home"),
            done("b", minutesAgo: 40, title: "Tax forms"),
        ], searchText: "flight")
        XCTAssertEqual(ids(inbox.done), ["a"])
    }

    func testEmptySectionsAreLeftOut() {
        let inbox = make([chat("recent", minutesAgo: 10)])
        XCTAssertEqual(layout(inbox, .all), ["earlier:recent"])
        XCTAssertTrue(inbox.sections(for: .needsYou).isEmpty)
        XCTAssertTrue(inbox.sections(for: .done).isEmpty)
    }

    func testDoneIsOfferedOnlyWhileAListedMachineTakesIt() {
        XCTAssertEqual(make([chat("recent")], supportsTriage: true).segments, [.all, .needsYou, .done])
        XCTAssertEqual(
            make([chat("recent")], supportsTriage: false).segments, [.all, .needsYou],
            "An older Mac can't mark anything Done, so Done would always be empty"
        )
    }

    func testRowsAnsweredFromTheirCardStopCountingAsNeedingThePerson() {
        let inbox = make([approval("ask-1"), approval("ask-2"), chat("recent")])
        XCTAssertEqual(inbox.needsYouCount, 2)
        let answered = AidenHostObjectID(instanceId: "mac-a", deviceId: "phone", objectId: "ask-1")
        XCTAssertEqual(inbox.needsYouCount(excluding: [answered]), 1)
        let elsewhere = AidenHostObjectID(instanceId: "mac-b", deviceId: "phone", objectId: "ask-2")
        XCTAssertEqual(inbox.needsYouCount(excluding: [elsewhere]), 2, "A row this Inbox doesn't list took one off")
    }

    func testAnAnsweredRowNeedsThePersonAgainOnceItsMachineListsANewerVersion() {
        let asked = approval("ask-1")
        let row = AidenHostObjectID(instanceId: "mac-a", deviceId: "phone", objectId: "ask-1")
        let answered = [row: asked.inboxPromptVersion]
        XCTAssertEqual(make([asked]).answeredRows(answered), [row])

        // The same chat asks again: a new revision and a newer update.
        var askedAgain = approval("ask-1")
        askedAgain.revision = "rev-ask-1-next"
        askedAgain.updatedAt = asked.updatedAt.addingTimeInterval(30)
        let later = make([askedAgain])
        XCTAssertTrue(later.answeredRows(answered).isEmpty, "The new approval was hidden as already answered")
        XCTAssertEqual(later.needsYouCount(excluding: later.answeredRows(answered)), 1)
        XCTAssertTrue(make([chat("recent")]).answeredRows(answered).isEmpty, "A row that left Needs you still counted as answered")
    }

    func testNeedsYouCarriesItsCountOnlyWhileItHasOne() {
        XCTAssertEqual(AidenInboxSegment.needsYou.title(needsYouCount: 2), "Needs you · 2")
        XCTAssertEqual(AidenInboxSegment.needsYou.title(needsYouCount: 0), "Needs you")
        XCTAssertEqual(AidenInboxSegment.done.title(needsYouCount: 2), "Done")
    }

    func testTheDemoMarksOneChatFromEarlierOnDone() throws {
        let stamp = ISO8601DateFormatter().string(from: Date().addingTimeInterval(-3600))
        func row(_ id: String, bucket: String, state: String = "idle") -> [String: Any] {
            ["id": id, "workspaceId": "default", "title": id, "titlePending": false,
             "createdAt": stamp, "updatedAt": stamp, "revision": "rev_" + String(repeating: "A", count: 43),
             "activity": state == "idle" ? "idle" : "active", "rowState": state, "unread": false,
             "inboxBucket": bucket, "inboxSortAt": stamp]
        }
        let rows = AidenDemoInboxPrompts.markingDone([
            row("ask", bucket: "needs_you", state: "needs_approval"),
            row("first-earlier", bucket: "earlier"),
            row("second-earlier", bucket: "earlier"),
        ])
        let summaries = try rows.map {
            try AidenRemoteJSONDecoder.decode(AidenChatSummary.self, from: JSONSerialization.data(withJSONObject: $0))
        }
        let doneRows = summaries.filter { AidenUnifiedInbox.doneAt($0, now: Date()) != nil }
        XCTAssertEqual(doneRows.map(\.id), ["first-earlier"])
        XCTAssertEqual(doneRows.first?.inbox.bucket, AidenInboxBucket.done, "The host would still list it in Earlier")
    }

    func testSnoozedListsFutureSnoozesSoonestFirstAndDoneWins() {
        func snoozed(_ id: String, aheadMinutes: Double, doneMinutesAgo: Double? = nil) -> AidenChatSummary {
            chat(id, minutesAgo: 5, inbox: AidenChatInboxSignals(
                doneAt: doneMinutesAgo.map(ago),
                snoozedUntil: now.addingTimeInterval(aheadMinutes * 60)
            ))
        }
        let inbox = make([
            snoozed("later", aheadMinutes: 120),
            snoozed("soon", aheadMinutes: 15),
            snoozed("expired", aheadMinutes: -5),
            snoozed("both", aheadMinutes: 30, doneMinutesAgo: 10),
        ])
        XCTAssertEqual(ids(inbox.snoozed), ["soon", "later"])
        XCTAssertEqual(layout(inbox, .snoozed), ["snoozed:soon,later"])
        XCTAssertEqual(ids(inbox.done), ["both"], "Done wins over Snoozed")
        XCTAssertEqual(inbox.segments, [.all, .needsYou, .done, .snoozed])
    }

    func testSnoozedExcludesHiddenAndBlockedComputers() {
        let snooze = chat("s1", minutesAgo: 5, inbox: AidenChatInboxSignals(snoozedUntil: now.addingTimeInterval(3600)))
        let inbox = AidenUnifiedInbox.make(
            snapshots: [
                AidenHostInboxSnapshot(
                    instanceId: "hidden-mac", deviceId: "phone", chats: [snooze],
                    workspaceNames: ["default": "Project"], isOnline: true, isBlocked: false,
                    fetchedAt: now, supportsTriage: true
                ),
                AidenHostInboxSnapshot(
                    instanceId: "blocked-mac", deviceId: "phone", chats: [snooze],
                    workspaceNames: ["default": "Project"], isOnline: true, isBlocked: true,
                    fetchedAt: now, supportsTriage: true
                ),
            ],
            filter: .all,
            hiddenMachines: ["hidden-mac"],
            openChat: nil,
            now: now
        )
        XCTAssertTrue(inbox.snoozed.isEmpty)
    }
}
