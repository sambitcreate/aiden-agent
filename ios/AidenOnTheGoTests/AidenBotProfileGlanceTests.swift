import Foundation
import XCTest
@testable import AidenOnTheGo

/// The Bot profile's glance, from what a Mac sends: the state under the name,
/// the buttons and the Memory line.
final class AidenBotProfileGlanceTests: XCTestCase {
    private let now = Date(timeIntervalSince1970: 1_800_000_000)
    private let locale = Locale(identifier: "en_US")

    private func decode<T: Decodable>(_ type: T.Type, _ value: Any) throws -> T {
        try AidenRemoteJSONDecoder.decode(type, from: JSONSerialization.data(withJSONObject: value))
    }

    // MARK: Header

    func testAQuietBotSaysNothingUntilTheMacReportsWhenItWasActive() {
        XCTAssertNil(AidenBotProfileGlance.stateLine(
            sessionState: .idle, paused: false, lastActive: nil, now: now, locale: locale
        ))
    }

    func testAQuietBotSaysHowLongAgoItWasActive() throws {
        let line = try XCTUnwrap(AidenBotProfileGlance.stateLine(
            sessionState: .idle, paused: false, lastActive: now.addingTimeInterval(-4 * 60), now: now, locale: locale
        ))
        XCTAssertTrue(line.hasPrefix("Active "), line)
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
            try decode(AidenBotSummary.self, [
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
        let line = try XCTUnwrap(AidenBotProfileGlance.stateLine(
            sessionState: .idle, paused: false,
            lastActive: same.lastActiveAt, now: lastActive.addingTimeInterval(5 * 60), locale: locale
        ))
        XCTAssertTrue(line.hasPrefix("Active "), line)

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
            AidenBotProfileGlance.lastActive(shown: opened, refreshed: try list([try summary(lastActiveAt: "2026-11-29T08:00:00.000Z")])),
            opened.lastActiveAt,
            "An older list never turns the time back"
        )
        XCTAssertEqual(
            AidenBotProfileGlance.lastActive(shown: opened, refreshed: try list([try summary(id: "bot_2", lastActiveAt: "2026-11-29T12:00:00.000Z")])),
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
            .message(AidenBotSessionMessage(
                id: "m1", role: .user, text: "Hi", createdAt: try stamp("2026-11-29T08:00:00.000Z"), label: nil, interrupted: false
            )),
            .memoryUpdate(id: "u1", createdAt: try stamp("2026-11-29T10:30:00.000Z")),
            .message(AidenBotSessionMessage(
                id: "m2", role: .assistant, text: "Done", createdAt: try stamp("2026-11-29T10:00:00.000Z"), label: nil, interrupted: false
            )),
            .memoryUpdate(id: "u2", createdAt: nil),
        ]
        let chatTime = try XCTUnwrap(AidenBotProfileGlance.lastActivity(in: entries))
        XCTAssertEqual(chatTime, try stamp("2026-11-29T10:30:00.000Z").date, "The newest thing the chat saw")
        XCTAssertNil(AidenBotProfileGlance.lastActivity(in: []))

        let listed = try decode(AidenBotSummary.self, [
            "id": "bot_1", "name": "Relay", "purpose": "",
            "avatar": ["semantic": ["version": 1, "shape": "hex", "color": "mint"]],
            "health": "ready", "sessionState": "idle",
            "createdAt": "2026-11-01T10:00:00.000Z", "updatedAt": "2026-11-01T10:00:00.000Z",
            "revision": "bot_revision_1", "lastActiveAt": "2026-11-28T09:00:00.000Z",
        ])
        let opened = listed.lastActive(atLeast: chatTime)
        XCTAssertEqual(opened.lastActiveAt, chatTime)
        let line = try XCTUnwrap(AidenBotProfileGlance.stateLine(
            sessionState: .idle, paused: false,
            lastActive: opened.lastActiveAt, now: chatTime.addingTimeInterval(4 * 60), locale: locale
        ))
        XCTAssertTrue(line.contains("4"), "Minutes since the chat, not a day since the list: \(line)")

        let older = try stamp("2026-11-20T09:00:00.000Z").date
        XCTAssertEqual(listed.lastActive(atLeast: older), listed, "An older chat never moves the time back")
        XCTAssertEqual(listed.lastActive(atLeast: nil), listed)
    }

    func testAWorkingBotSaysSoInsteadOfWhenItWasLastActive() {
        let line = AidenBotProfileGlance.stateLine(
            sessionState: .running, paused: false,
            lastActive: now.addingTimeInterval(-600), now: now, locale: locale
        )
        XCTAssertEqual(line, "Working")
    }

    func testAPausedBotLeadsWithPausedEvenBeforeTheMacAgrees() {
        // The page shows a Pause tap at once; the Mac's state still says idle.
        let line = AidenBotProfileGlance.stateLine(
            sessionState: .idle, paused: true, lastActive: nil, now: now, locale: locale
        )
        XCTAssertEqual(line, "Paused")
    }

    func testAPausedBotStillSaysWhenItWasLastActive() throws {
        let line = try XCTUnwrap(AidenBotProfileGlance.stateLine(
            sessionState: .paused, paused: true, lastActive: now.addingTimeInterval(-4 * 60), now: now, locale: locale
        ))
        XCTAssertTrue(line.hasPrefix("Paused · active "), line)
    }

    // MARK: Buttons

    func testChatIsAlwaysOfferedAndPauseTurnsIntoResume() {
        XCTAssertEqual(AidenBotProfileGlance.actions(offersVoice: false, canPause: false, paused: false), [.chat])
        XCTAssertEqual(AidenBotProfileGlance.actions(offersVoice: true, canPause: true, paused: false), [.chat, .voice, .pause])
        XCTAssertEqual(AidenBotProfileGlance.actions(offersVoice: false, canPause: true, paused: true), [.chat, .resume])
    }

    // MARK: Memory

    private func memory(user: [String], notes: [String], readable: Bool = true) throws -> AidenBotMemory {
        func group(_ texts: [String], start: Int) -> [String: Any] {
            [
                "entries": texts.enumerated().map { ["id": String(format: "%016x", start + $0.offset), "text": $0.element] },
                "usedChars": texts.reduce(0) { $0 + $1.count }, "limitChars": 2_000, "overBudget": false,
            ]
        }
        return try decode(AidenBotMemory.self, [
            "botId": "bot_scout", "revision": "00000000000000aa", "readable": readable,
            "memory": group(notes, start: 100), "user": group(user, start: 1), "updatedAt": NSNull(),
        ])
    }

    /// The Memory line is a number, or words when a number would mislead.
    func testTheMemoryLineCountsWhatItRemembers() throws {
        XCTAssertEqual(AidenBotMemoryCopy.count(try memory(user: ["Vegetarian"], notes: ["A", "B"])), "3")
        XCTAssertEqual(AidenBotMemoryCopy.count(try memory(user: [], notes: [])), "Nothing yet")
        XCTAssertEqual(
            AidenBotMemoryCopy.count(try memory(user: [], notes: [], readable: false)), "Couldn’t be read",
            "Unreadable is not empty"
        )
    }
}
