import Foundation
import XCTest
@testable import AidenOnTheGo

/// The Bot profile's glance, from what a Mac sends: the line under the name,
/// the tiles, the memory chips and what the Bot can use.
final class AidenBotProfileGlanceTests: XCTestCase {
    private let now = Date(timeIntervalSince1970: 1_800_000_000)
    private let locale = Locale(identifier: "en_US")

    private func decode<T: Decodable>(_ type: T.Type, _ value: Any) throws -> T {
        try AidenRemoteJSONDecoder.decode(type, from: JSONSerialization.data(withJSONObject: value))
    }

    // MARK: Header

    func testHeaderNamesTheMacAndLeavesOutLastActiveUntilTheMacReportsIt() {
        let line = AidenBotProfileGlance.headerLine(
            machineName: "Studio Mac", sessionState: .idle, paused: false, lastActive: nil, now: now, locale: locale
        )
        XCTAssertEqual(line, "Runs on Studio Mac")
    }

    func testHeaderAddsHowLongAgoTheBotWasActiveWhenKnown() throws {
        let line = try XCTUnwrap(
            AidenBotProfileGlance.headerLine(
                machineName: "Studio Mac", sessionState: .idle, paused: false,
                lastActive: now.addingTimeInterval(-4 * 60), now: now, locale: locale
            ))
        XCTAssertTrue(line.hasPrefix("Runs on Studio Mac · active "), line)
        XCTAssertTrue(line.contains("4"), line)
    }

    /// A Bot chat swaps the list's summary for one made from the Bot's
    /// detail, which never says when the Bot was active. The profile opened
    /// from that chat still has the list's time, and only for the same Bot.
    func testASummaryFromTheDetailKeepsTheListsRecencyForTheSameBot() throws {
        let url = try XCTUnwrap(Bundle(for: Self.self).url(forResource: "contract", withExtension: "json"))
        let shared = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
        let detailObject = try XCTUnwrap(shared["botDetail"] as? [String: Any])
        let detail = try decode(AidenBotDetail.self, detailObject)
        func listed(id: String) throws -> AidenBotSummary {
            try decode(
                AidenBotSummary.self,
                [
                    "id": id, "name": "Listed", "purpose": "",
                    "avatar": ["semantic": ["version": 1, "shape": "hex", "color": "mint"]],
                    "health": "ready", "sessionState": "idle",
                    "createdAt": "2026-11-01T10:00:00.000Z", "updatedAt": "2026-11-01T10:00:00.000Z",
                    "revision": "bot_revision_listed",
                    "lastActiveAt": "2026-11-12T09:00:00.000Z", "lastTurnEnd": "failed",
                ])
        }

        let same = AidenBotSummary(detail: detail, listed: try listed(id: detail.id))
        let lastActive = try XCTUnwrap(same.lastActiveAt, "The list's time survives the detail")
        XCTAssertEqual(same.lastTurnEnd, .failed)
        XCTAssertEqual(same.name, detail.name, "Everything else comes from the detail")
        let line = try XCTUnwrap(
            AidenBotProfileGlance.headerLine(
                machineName: "Studio Mac", sessionState: .idle, paused: false,
                lastActive: same.lastActiveAt, now: lastActive.addingTimeInterval(5 * 60), locale: locale
            ))
        XCTAssertTrue(line.hasPrefix("Runs on Studio Mac · active "), line)

        let other = AidenBotSummary(detail: detail, listed: try listed(id: detail.id + "_other"))
        XCTAssertNil(other.lastActiveAt, "Another Bot's time is never lent")
        XCTAssertFalse(other.lastTurnEndedUncleanly)
        XCTAssertNil(AidenBotSummary(detail: detail).lastActiveAt)
    }

    /// A pull to refresh reads the Bot list again, so "active … ago" moves on
    /// with it; a list without this Bot, or without a time, keeps what shows,
    /// and an older list never turns the time back.
    func testAPullToRefreshMovesTheLastActiveTimeOnWithTheBotList() throws {
        func summary(id: String = "bot_1", lastActiveAt: String?) throws -> [String: Any] {
            var object: [String: Any] = [
                "id": id, "name": "Scout", "purpose": "",
                "avatar": ["semantic": ["version": 1, "shape": "hex", "color": "mint"]],
                "health": "ready", "sessionState": "idle",
                "createdAt": "2026-11-01T10:00:00.000Z", "updatedAt": "2026-11-01T10:00:00.000Z",
                "revision": "bot_revision_\(id)",
            ]
            object["lastActiveAt"] = lastActiveAt
            return object
        }
        func list(_ bots: [[String: Any]]) throws -> AidenBotList {
            try AidenBotList(bots: bots.map { try decode(AidenBotSummary.self, $0) })
        }
        let opened = try decode(AidenBotSummary.self, try summary(lastActiveAt: "2026-11-29T09:00:00.000Z"))
        let later = try XCTUnwrap(opened.lastActiveAt).addingTimeInterval(2 * 3_600)

        let moved = AidenBotProfileGlance.lastActive(
            shown: opened, refreshed: try list([try summary(lastActiveAt: "2026-11-29T11:00:00.000Z")])
        )
        XCTAssertEqual(moved, later)
        XCTAssertEqual(
            AidenBotProfileGlance.lastActive(
                shown: opened, refreshed: try list([try summary(lastActiveAt: "2026-11-29T08:00:00.000Z")])),
            opened.lastActiveAt,
            "An older list never turns the time back"
        )
        XCTAssertEqual(
            AidenBotProfileGlance.lastActive(
                shown: opened, refreshed: try list([try summary(id: "bot_2", lastActiveAt: "2026-11-29T12:00:00.000Z")])
            ),
            opened.lastActiveAt,
            "Another Bot's time is never lent"
        )
        XCTAssertEqual(
            AidenBotProfileGlance.lastActive(shown: opened, refreshed: try list([try summary(lastActiveAt: nil)])),
            opened.lastActiveAt
        )
    }

    /// The list's time is only as new as the list. Opened from a Bot chat
    /// that has seen the Bot at work since, the profile says the chat's time.
    func testAProfileOpenedFromTheChatSaysTheChatsNewerTime() throws {
        func stamp(_ text: String) throws -> AidenRemoteTimestamp {
            try AidenRemoteJSONDecoder.decode(AidenRemoteTimestamp.self, from: Data("\"\(text)\"".utf8))
        }
        let entries: [AidenBotSessionEntry] = [
            .message(
                AidenBotSessionMessage(
                    id: "m1", role: .user, text: "Hi", createdAt: try stamp("2026-11-29T08:00:00.000Z"), label: nil,
                    interrupted: false
                )),
            .memoryUpdate(id: "u1", createdAt: try stamp("2026-11-29T10:30:00.000Z")),
            .message(
                AidenBotSessionMessage(
                    id: "m2", role: .assistant, text: "Done", createdAt: try stamp("2026-11-29T10:00:00.000Z"),
                    label: nil, interrupted: false
                )),
            .memoryUpdate(id: "u2", createdAt: nil),
        ]
        let chatTime = try XCTUnwrap(AidenBotProfileGlance.lastActivity(in: entries))
        XCTAssertEqual(chatTime, try stamp("2026-11-29T10:30:00.000Z").date, "The newest thing the chat saw")
        XCTAssertNil(AidenBotProfileGlance.lastActivity(in: []))

        let listed = try decode(
            AidenBotSummary.self,
            [
                "id": "bot_1", "name": "Relay", "purpose": "",
                "avatar": ["semantic": ["version": 1, "shape": "hex", "color": "mint"]],
                "health": "ready", "sessionState": "idle",
                "createdAt": "2026-11-01T10:00:00.000Z", "updatedAt": "2026-11-01T10:00:00.000Z",
                "revision": "bot_revision_1", "lastActiveAt": "2026-11-28T09:00:00.000Z",
            ])
        let opened = listed.lastActive(atLeast: chatTime)
        XCTAssertEqual(opened.lastActiveAt, chatTime)
        let line = try XCTUnwrap(
            AidenBotProfileGlance.headerLine(
                machineName: "Studio Mac", sessionState: .idle, paused: false,
                lastActive: opened.lastActiveAt, now: chatTime.addingTimeInterval(4 * 60), locale: locale
            ))
        XCTAssertTrue(line.contains("4"), "Minutes since the chat, not a day since the list: \(line)")

        let older = try stamp("2026-11-20T09:00:00.000Z").date
        XCTAssertEqual(listed.lastActive(atLeast: older), listed, "An older chat never moves the time back")
        XCTAssertEqual(listed.lastActive(atLeast: nil), listed)
    }

    func testAWorkingBotSaysSoInsteadOfWhenItWasLastActive() {
        let line = AidenBotProfileGlance.headerLine(
            machineName: "Studio Mac", sessionState: .running, paused: false,
            lastActive: now.addingTimeInterval(-600), now: now, locale: locale
        )
        XCTAssertEqual(line, "Working · Runs on Studio Mac")
    }

    func testAPausedBotLeadsWithPausedEvenBeforeTheMacAgrees() {
        // The page shows a Pause tap at once; the Mac's state still says idle.
        let line = AidenBotProfileGlance.headerLine(
            machineName: nil, sessionState: .idle, paused: true, lastActive: nil, now: now, locale: locale
        )
        XCTAssertEqual(line, "Paused")
    }

    func testNoMacNameAndNothingToSayGivesNoLine() {
        XCTAssertNil(
            AidenBotProfileGlance.headerLine(
                machineName: "  ", sessionState: nil, paused: false, lastActive: nil, now: now, locale: locale
            ))
    }

    // MARK: Tiles

    func testChatIsAlwaysOfferedAndPauseTurnsIntoResume() {
        XCTAssertEqual(AidenBotProfileGlance.actions(offersVoice: false, canPause: false, paused: false), [.chat])
        XCTAssertEqual(
            AidenBotProfileGlance.actions(offersVoice: true, canPause: true, paused: false), [.chat, .voice, .pause])
        XCTAssertEqual(
            AidenBotProfileGlance.actions(offersVoice: false, canPause: true, paused: true), [.chat, .resume])
    }

    // MARK: Memory

    private func memory(user: [String], notes: [String], readable: Bool = true) throws -> AidenBotMemory {
        func group(_ texts: [String], start: Int) -> [String: Any] {
            [
                "entries": texts.enumerated().map {
                    ["id": String(format: "%016x", start + $0.offset), "text": $0.element]
                },
                "usedChars": texts.reduce(0) { $0 + $1.count }, "limitChars": 2_000, "overBudget": false,
            ]
        }
        return try decode(
            AidenBotMemory.self,
            [
                "botId": "bot_scout", "revision": "00000000000000aa", "readable": readable,
                "memory": group(notes, start: 100), "user": group(user, start: 1), "updatedAt": NSNull(),
            ])
    }

    func testChipsPutWhatTheBotKnowsAboutThePersonFirstAndCountTheRest() throws {
        let glance = AidenBotProfileGlance.memoryChips(
            try memory(
                user: ["Vegetarian", "Cooks for two"],
                notes: ["Shops on Saturdays", "No mushrooms", "Likes Thai"]
            ))
        XCTAssertEqual(glance.chips.map(\.text), ["Vegetarian", "Cooks for two", "Shops on Saturdays"])
        XCTAssertEqual(glance.more, 2)
    }

    func testUnreadableOrMissingMemoryShowsNoChips() throws {
        let unreadable = AidenBotProfileGlance.memoryChips(try memory(user: ["Vegetarian"], notes: [], readable: false))
        XCTAssertTrue(unreadable.chips.isEmpty)
        XCTAssertEqual(unreadable.more, 0)
        XCTAssertTrue(AidenBotProfileGlance.memoryChips(nil).chips.isEmpty)
    }

    func testUnreadableMemoryIsNotReportedAsEmpty() throws {
        XCTAssertEqual(
            AidenBotProfileGlance.memoryStatus(try memory(user: ["Vegetarian"], notes: [], readable: false)),
            .unreadable
        )
        XCTAssertEqual(
            AidenBotProfileGlance.memoryStatus(try memory(user: [], notes: [], readable: false)), .unreadable)
        XCTAssertEqual(AidenBotProfileGlance.memoryStatus(try memory(user: [], notes: [])), .empty)
        XCTAssertEqual(AidenBotProfileGlance.memoryStatus(try memory(user: ["  "], notes: [])), .empty)
        XCTAssertEqual(AidenBotProfileGlance.memoryStatus(nil), .unknown)
    }

    func testReadableMemoryCountsWhatIsBeyondTheChips() throws {
        XCTAssertEqual(
            AidenBotProfileGlance.memoryStatus(try memory(user: ["Vegetarian"], notes: ["A", "B", "C", "D"])),
            .remembers(more: 2)
        )
        XCTAssertEqual(
            AidenBotProfileGlance.memoryStatus(try memory(user: ["Vegetarian"], notes: [])), .remembers(more: 0))
    }

    // MARK: Can use

    private func catalog(shell: Bool = true, skillsEnabled: Bool = true) throws -> AidenBotCapabilityCatalog {
        func option(_ id: String, _ label: String, available: Bool = true) -> [String: Any] {
            ["id": id, "label": label, "available": available]
        }
        return try decode(
            AidenBotCapabilityCatalog.self,
            [
                "revision": "catalog_1",
                "providers": [],
                "fileScopes": [
                    ["id": "scope_home", "label": "Its own folder", "available": true, "kind": "bot_home"],
                    ["id": "scope_full", "label": "Your whole Mac", "available": false, "kind": "full_mac"],
                ],
                "shellAvailable": shell,
                "connections": [option("conn_reminders", "Reminders"), option("conn_mail", "Mail", available: false)],
                "skills": [option("skill_notes", "Notes")],
                "skillsEnabled": skillsEnabled,
                "otherCapabilities": [option("cap_web", "Web search")],
            ])
    }

    private func access(custom: [String: Any]? = nil) throws -> AidenBotAccessView {
        var value: [String: Any] = [
            "botId": "bot_scout", "accessMode": custom == nil ? "full" : "custom",
            "revision": "policy_1", "policyEpoch": "epoch_1", "summary": "Can use what you chose.",
        ]
        if let custom { value["custom"] = custom }
        return try decode(AidenBotAccessView.self, value)
    }

    func testFullAccessListsEverythingTheMacOffersAndNothingUnavailable() throws {
        let items = AidenBotProfileGlance.canUseItems(access: try access(), catalog: try catalog())
        XCTAssertEqual(items.map(\.title), ["Reminders", "Web search", "Notes", "Shell", "Its own folder"])
        // The page doesn't read the Mac's approval rules, so it claims no access.
        XCTAssertTrue(items.allSatisfy { $0.access == nil })
    }

    func testCustomAccessListsOnlyWhatWasChosen() throws {
        let items = AidenBotProfileGlance.canUseItems(
            access: try access(custom: [
                "fileScopeIds": [], "shellEnabled": false, "connectionIds": ["conn_reminders"],
                "skillIds": [], "otherCapabilityIds": ["cap_web"], "providerId": "provider_1", "modelId": "model_1",
            ]),
            catalog: try catalog()
        )
        XCTAssertEqual(items.map(\.id), ["conn_reminders", "cap_web"])
    }

    func testSkillsAndShellStayOffWhenTheMacTurnedThemOff() throws {
        let items = AidenBotProfileGlance.canUseItems(
            access: try access(), catalog: try catalog(shell: false, skillsEnabled: false))
        XCTAssertFalse(items.contains { $0.id == "shell" || $0.id == "skill_notes" })
    }

    // MARK: Routines

    func testARoutineSymbolFollowsHowOftenItRuns() {
        let morning = AidenBotProfileGlance.routineSymbol(.daily(time: "08:00"))
        let evening = AidenBotProfileGlance.routineSymbol(.daily(time: "18:30"))
        XCTAssertNotEqual(morning, evening, "A morning routine looks like an evening one")
        XCTAssertEqual(
            AidenBotProfileGlance.routineSymbol(.daily(time: "07:15")), morning,
            "Two morning routines look different"
        )
        XCTAssertNotEqual(
            AidenBotProfileGlance.routineSymbol(.weekdays(time: "09:00")),
            AidenBotProfileGlance.routineSymbol(.daily(time: "09:00"))
        )
    }

    func testAKnownConnectionGetsItsOwnSymbolAndAnUnknownOneTheGenericPiece() {
        let reminders = AidenBotProfileGlance.symbol(forLabel: "Reminders", id: "conn_reminders")
        let mail = AidenBotProfileGlance.symbol(forLabel: "Mail", id: "conn_mail")
        let unknown = AidenBotProfileGlance.symbol(forLabel: "Frobnicator", id: "conn_x")
        let otherUnknown = AidenBotProfileGlance.symbol(forLabel: "Widget Pro", id: "conn_y")
        XCTAssertEqual(unknown, otherUnknown, "Unknown connections should share the generic symbol")
        XCTAssertNotEqual(reminders, unknown)
        XCTAssertNotEqual(mail, unknown)
        XCTAssertNotEqual(reminders, mail)
    }
}
