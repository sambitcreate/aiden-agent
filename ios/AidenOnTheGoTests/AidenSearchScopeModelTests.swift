#if DEBUG
import XCTest
@testable import AidenOnTheGo

/// Search's All, Chats and Bots scopes, and the Bots it finds by name.
@MainActor
final class AidenSearchScopeModelTests: XCTestCase {
    private let now = Date(timeIntervalSince1970: 1_787_100_000)
    private let clock = AidenManualClock()
    private let desk = AidenBotDesk()
    private var machineList: [AidenSearchMachine] = []
    private var snapshots: [AidenHostInboxSnapshot] = []

    // MARK: Fixtures

    private func makeModel() -> AidenSearchModel {
        AidenSearchModel(
            chatInput: { [unowned self] in AidenSearchChatInput(snapshots: snapshots) },
            machines: { [unowned self] in machineList },
            now: { [unowned self] in now },
            clock: clock
        )
    }

    private func machine(_ id: String, _ name: String) -> AidenSearchMachine {
        let desk = desk
        return AidenSearchMachine(
            instanceId: id, deviceId: "phone", name: name,
            canReadBots: true, isConnected: true,
            searchBots: { query in try await desk.search(machine: id, query: query) }
        )
    }

    private func stamp(_ minutesAgo: Double) -> String {
        let formatter = ISO8601DateFormatter()
        formatter.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        return formatter.string(from: now.addingTimeInterval(-minutesAgo * 60))
    }

    private func chat(_ id: String, _ title: String) -> AidenChatSummary {
        let updated = now.addingTimeInterval(-300)
        return AidenChatSummary(
            id: id, workspaceId: "default", title: title, titlePending: false,
            createdAt: updated.addingTimeInterval(-60), updatedAt: updated,
            revision: "rev-\(id)", activity: .idle
        )
    }

    private func bot(_ id: String, _ name: String, minutesAgo: Double) -> AidenBotSummary {
        let object: [String: Any] = [
            "id": id, "name": name, "purpose": "",
            "avatar": ["semantic": ["version": 1, "shape": "orb", "color": "rose"]],
            "health": "ready", "sessionState": "idle",
            "createdAt": stamp(minutesAgo + 60), "updatedAt": stamp(minutesAgo),
            "revision": "rev-\(id)",
        ]
        // Built from literals above.
        let data = try! JSONSerialization.data(withJSONObject: object)
        return try! AidenRemoteJSONDecoder.decode(AidenBotSummary.self, from: data)
    }

    private func conversation(_ chatId: String, bot botId: String, title: String, minutesAgo: Double) -> AidenBotConversationItem {
        let object: [String: Any] = [
            "chatId": chatId, "botId": botId, "title": title, "preview": "About \(title)",
            "activityState": "idle", "canRespondToApproval": false,
            "createdAt": stamp(minutesAgo), "updatedAt": stamp(minutesAgo), "revision": "rev-\(chatId)",
        ]
        let data = try! JSONSerialization.data(withJSONObject: object)
        return try! AidenRemoteJSONDecoder.decode(AidenBotConversationItem.self, from: data)
    }

    private func snapshot(_ instanceId: String, chats: [AidenChatSummary] = [], bots: [AidenBotSummary] = []) -> AidenHostInboxSnapshot {
        var snapshot = AidenHostInboxSnapshot(
            instanceId: instanceId, deviceId: "phone", chats: chats,
            workspaceNames: ["default": "Project"], isOnline: true, isBlocked: false, fetchedAt: now
        )
        snapshot.bots = bots
        return snapshot
    }

    private func settle(_ what: String, until condition: () -> Bool) async {
        for _ in 0..<2_000 {
            if condition() { return }
            await Task.yield()
        }
        XCTFail("Never settled: \(what)")
    }

    /// Runs the current query and scope to the end, past the debounce when it
    /// asks a machine.
    private func run(_ model: AidenSearchModel) async {
        let task = Task { await model.run() }
        for _ in 0..<200 {
            if clock.sleeperCount > 0 { break }
            await Task.yield()
        }
        clock.advance(by: .milliseconds(300))
        await task.value
    }

    // MARK: Scopes

    func testChatsScopeShowsOnlyChatsAndAsksNoMachine() async {
        snapshots = [snapshot("studio", chats: [chat("c1", "Scout the venue")], bots: [bot("bot_scout", "Scout", minutesAgo: 5)])]
        machineList = [machine("studio", "Studio Mac")]
        desk.reply("studio", "scout", [conversation("chat_1", bot: "bot_scout", title: "Scout digest", minutesAgo: 5)])
        let model = makeModel()
        model.scope = .chats
        model.query = "scout"

        await run(model)

        XCTAssertEqual(model.chats.map(\.id.objectId), ["c1"])
        XCTAssertTrue(desk.asks.isEmpty, "The Chats scope asked a machine")
        XCTAssertEqual(model.botResults, [])
        XCTAssertFalse(model.isSearchingBots)
        XCTAssertEqual(model.unsearchedMachines, [])
    }

    func testBotsScopeHidesChats() async {
        snapshots = [snapshot("studio", chats: [chat("c1", "Scout the venue")])]
        machineList = [machine("studio", "Studio Mac")]
        desk.reply("studio", "scout", [conversation("chat_1", bot: "bot_scout", title: "Scout digest", minutesAgo: 5)])
        let model = makeModel()
        model.scope = .bots
        model.query = "scout"

        await run(model)

        XCTAssertEqual(model.chats, [])
        XCTAssertEqual(desk.asks, ["studio: scout"])
        XCTAssertEqual(model.botResults.map(\.id.objectId), ["bot_scout"])
    }

    /// Switching to Chats and back shows what All found without asking twice.
    func testReturningToAllKeepsWhatItFound() async {
        machineList = [machine("studio", "Studio Mac")]
        desk.reply("studio", "scout", [conversation("chat_1", bot: "bot_scout", title: "Scout digest", minutesAgo: 5)])
        let model = makeModel()
        model.query = "scout"
        await run(model)
        XCTAssertEqual(model.botResults.count, 1)

        model.scope = .chats
        await run(model)
        XCTAssertEqual(model.botResults, [])

        model.scope = .all
        let again = Task { await model.run() }
        await again.value
        XCTAssertEqual(desk.asks, ["studio: scout"], "Coming back to All asked again")
        XCTAssertEqual(model.botResults.map(\.id.objectId), ["bot_scout"])
    }

    /// Leaving for Chats stops the search: a reply still on its way is dropped,
    /// and coming back asks again behind the skeleton.
    func testLeavingForChatsWhileAMachineAnswersDropsItsReply() async {
        machineList = [machine("studio", "Studio Mac")]
        desk.hold("studio", "scout", ignoringCancellation: true)
        let model = makeModel()
        model.query = "scout"
        let first = Task { await model.run() }
        await settle("debounce") { clock.sleeperCount == 1 }
        clock.advance(by: .milliseconds(300))
        await settle("asked") { desk.asks.count == 1 }

        model.scope = .chats
        await model.run()
        desk.release("studio", "scout", [conversation("chat_1", bot: "bot_scout", title: "Scout digest", minutesAgo: 5)])
        await first.value

        model.scope = .all
        XCTAssertEqual(model.botResults, [], "A reply to the search that was left showed")
        XCTAssertTrue(model.isSearchingBots)
        desk.reply("studio", "scout", [conversation("chat_1", bot: "bot_scout", title: "Scout digest", minutesAgo: 5)])
        await run(model)
        XCTAssertEqual(desk.asks, ["studio: scout", "studio: scout"])
        XCTAssertEqual(model.botResults.map(\.id.objectId), ["bot_scout"])
    }

    // MARK: Bots by name

    /// A loaded Bot whose name matches shows as soon as it's typed, before any
    /// machine answers, and it shows once even when its conversation matches too.
    func testABotIsFoundByNameAndListedOnce() async {
        snapshots = [snapshot("studio", bots: [
            bot("bot_scout", "Scout", minutesAgo: 30),
            bot("bot_ledger", "Ledger", minutesAgo: 1),
            bot("bot_scouter", "Scoüter", minutesAgo: 10),
        ])]
        machineList = [machine("studio", "Studio Mac")]
        desk.hold("studio", "scout", ignoringCancellation: false)
        let model = makeModel()
        model.query = "SCOUT"

        // Nothing has been asked yet: both name matches show, newest first.
        XCTAssertEqual(model.botResults.map(\.name), ["Scoüter", "Scout"])
        XCTAssertEqual(model.botResults.map(\.matchedConversation), [false, false])
        XCTAssertEqual(model.botResults.first?.machineName, "Studio Mac")

        model.query = "scout"
        let task = Task { await model.run() }
        await settle("debounce") { clock.sleeperCount == 1 }
        clock.advance(by: .milliseconds(300))
        await settle("asked") { desk.asks.count == 1 }
        desk.release("studio", "scout", [conversation("chat_9", bot: "bot_scout", title: "Weekly scout digest", minutesAgo: 2)])
        await task.value

        let results = model.botResults
        XCTAssertEqual(results.map(\.id.objectId), ["bot_scout", "bot_scouter"], "The conversation's newer time moved Scout up")
        XCTAssertEqual(results.first?.name, "Scout", "A conversation hit shows by its Bot's name")
        XCTAssertEqual(results.first?.matchedConversation, true)
        XCTAssertEqual(results.first?.preview, "About Weekly scout digest")
        XCTAssertNotNil(results.first?.avatar)
    }
}
#endif
