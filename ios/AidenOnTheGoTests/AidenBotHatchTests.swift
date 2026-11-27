import XCTest
@testable import AidenOnTheGo

/// Meet your Bot (screen 06): which card shows, when Continue works, and
/// what the last card says the new Bot can use.
final class AidenBotHatchTests: XCTestCase {
    // MARK: Steps

    func testOneComputerSkipsWhereItLives() {
        var flow = AidenBotHatchFlow()
        var seen = [flow.step]
        while flow.advance(showsComputer: false) { seen.append(flow.step) }
        XCTAssertEqual(seen, [.look, .name, .connections])
        XCTAssertTrue(flow.isLast(showsComputer: false))
        XCTAssertEqual(flow.position(showsComputer: false).index, 2)
        XCTAssertEqual(flow.position(showsComputer: false).count, 3)
    }

    func testAChoiceOfComputersAddsItsCardBeforeWhatItCanUse() {
        var flow = AidenBotHatchFlow()
        var seen = [flow.step]
        while flow.advance(showsComputer: true) { seen.append(flow.step) }
        XCTAssertEqual(seen, [.look, .name, .computer, .connections])
        XCTAssertEqual(flow.position(showsComputer: true).count, 4)
        var back: [AidenBotHatchStep] = []
        while flow.back(showsComputer: true) { back.append(flow.step) }
        XCTAssertEqual(back, [.computer, .name, .look], "Back walks the same cards in reverse")
        XCTAssertTrue(flow.isFirst(showsComputer: true))
        XCTAssertFalse(flow.back(showsComputer: true), "there is nothing before the look")
    }

    func testTheComputerCardGoingAwayMovesOnToWhatItCanUse() {
        var flow = AidenBotHatchFlow()
        flow.advance(showsComputer: true)
        flow.advance(showsComputer: true)
        XCTAssertEqual(flow.step, .computer)
        // The second Mac unpairs while its card shows.
        XCTAssertTrue(flow.isLast(showsComputer: false))
        XCTAssertEqual(flow.position(showsComputer: false).index, 2)
        XCTAssertFalse(flow.advance(showsComputer: false), "Continue on the last card creates; it does not move")
        XCTAssertEqual(flow.step, .connections)
        XCTAssertTrue(flow.back(showsComputer: false))
        XCTAssertEqual(flow.step, .name)
    }

    func testContinueNeedsANameAndAComputerThatCanTakeTheBot() {
        var flow = AidenBotHatchFlow()
        XCTAssertTrue(flow.canContinue(showsComputer: true, nameIsValid: false, machineCanStart: false), "the look always moves on")
        flow.advance(showsComputer: true)
        XCTAssertFalse(flow.canContinue(showsComputer: true, nameIsValid: false, machineCanStart: true))
        XCTAssertTrue(flow.canContinue(showsComputer: true, nameIsValid: true, machineCanStart: false), "the computer is the next card's question")
        flow.advance(showsComputer: true)
        XCTAssertFalse(flow.canContinue(showsComputer: true, nameIsValid: true, machineCanStart: false))
        XCTAssertTrue(flow.canContinue(showsComputer: true, nameIsValid: true, machineCanStart: true))
        flow.advance(showsComputer: true)
        XCTAssertFalse(flow.canContinue(showsComputer: true, nameIsValid: false, machineCanStart: true), "Create still needs a name")
        XCTAssertFalse(flow.canContinue(showsComputer: true, nameIsValid: true, machineCanStart: false), "and a computer that takes it")
        XCTAssertTrue(flow.canContinue(showsComputer: true, nameIsValid: true, machineCanStart: true))
    }

    // MARK: Copy

    func testTheTitleGreetsTheBotByItsName() {
        XCTAssertEqual(AidenBotHatchCopy.title(name: ""), "Meet your Bot")
        XCTAssertEqual(AidenBotHatchCopy.title(name: "   "), "Meet your Bot")
        XCTAssertEqual(AidenBotHatchCopy.title(name: "  Meal Planner "), "Meet Meal Planner")
    }

    func testANameIsOneTheMacWouldTake() {
        XCTAssertTrue(AidenBotHatchCopy.isValidName("Meal Planner"))
        XCTAssertTrue(AidenBotHatchCopy.isValidName("  Meal Planner  "), "spaces around it are trimmed")
        XCTAssertFalse(AidenBotHatchCopy.isValidName(""))
        XCTAssertFalse(AidenBotHatchCopy.isValidName("   \n"))
        XCTAssertFalse(AidenBotHatchCopy.isValidName(String(repeating: "x", count: 10_000)))
    }

    // MARK: What it can use

    func testWhatItCanUseIsWhatTheRecommendedAccessTurnsOn() throws {
        let catalog = try catalog(full)
        let items = AidenBotHatchCopy.canUseItems(catalog)
        let access = try XCTUnwrap(AidenBotCustomAccessDraft(catalog: catalog))
        let ids = Set(items.map(\.id))
        XCTAssertTrue(access.connectionIDs.isSubset(of: ids), "every connection a new Bot gets is listed")
        XCTAssertTrue(access.otherCapabilityIDs.isSubset(of: ids))
        XCTAssertTrue(access.skillIDs.isSubset(of: ids))
        XCTAssertEqual(items.map(\.title), ["Calendar", "Web", "Files", "Terminal", "Research brief"])
        XCTAssertEqual(items.first?.symbol, "calendar")
        XCTAssertEqual(items.first(where: { $0.title == "Web" })?.symbol, "globe")
        XCTAssertTrue(items.allSatisfy { $0.access == .allowed })
        XCTAssertEqual(Set(items.map(\.id)).count, items.count, "ids are unique, for the card's ForEach")
    }

    func testUnavailableToolsAndSwitchedOffSkillsAreLeftOut() throws {
        let catalog = try catalog(sparse)
        let items = AidenBotHatchCopy.canUseItems(catalog)
        let access = try XCTUnwrap(AidenBotCustomAccessDraft(catalog: catalog))
        XCTAssertEqual(items.map(\.title), ["Mail"], "only what this computer offers, and no skills while they are off")
        XCTAssertFalse(access.shellEnabled, "no terminal is listed because none is given")
        XCTAssertTrue(access.fileScopeIDs.isEmpty, "no Files row because no folder is shared")
    }

    private func catalog(_ json: String) throws -> AidenBotCapabilityCatalog {
        try AidenRemoteJSONDecoder.decode(AidenBotCapabilityCatalog.self, from: Data(json.utf8))
    }

    private let full = """
    {"revision":"cat_1","skillsEnabled":true,
     "providers":[{"id":"p","label":"P","available":true,"models":[{"id":"m","label":"M","available":true,"supportsImages":false}]}],
     "fileScopes":[{"id":"scope.full_mac","label":"Full Mac","available":true,"kind":"full_mac"}],
     "shellAvailable":true,
     "connections":[{"id":"connection.calendar","label":"Calendar","available":true},
                    {"id":"connection.drive","label":"Drive","available":false}],
     "skills":[{"id":"skill.research","label":"Research brief","available":true}],
     "otherCapabilities":[{"id":"capability.web","label":"Web","available":true}]}
    """

    private let sparse = """
    {"revision":"cat_2","skillsEnabled":false,
     "providers":[{"id":"p","label":"P","available":true,"models":[{"id":"m","label":"M","available":true,"supportsImages":false}]}],
     "fileScopes":[{"id":"scope.documents","label":"Documents","available":false,"kind":"approved_location"}],
     "shellAvailable":false,
     "connections":[{"id":"connection.gmail","label":"Mail","available":true}],
     "skills":[{"id":"skill.research","label":"Research brief","available":true}],
     "otherCapabilities":[{"id":"capability.web","label":"Web","available":false}]}
    """
}

/// Delete Bot (screen 26): the Bot leaves the list the moment the person
/// confirms, and comes back if its Mac refuses.
@MainActor
final class AidenBotDeleteQueueTests: XCTestCase {
    private let key = AidenBotDeleteQueue.Key(instanceId: "mac_a", botID: "bot_travel")

    private struct Refused: Error {}

    func testTheBotIsHiddenBeforeTheMacAnswersAndStaysGoneOnceItAgrees() async {
        let queue = AidenBotDeleteQueue()
        var hiddenWhileSending: Bool?
        let deleted = await queue.delete(key, name: "Travel Desk") {
            hiddenWhileSending = queue.isHidden("bot_travel", on: "mac_a")
        }
        XCTAssertEqual(hiddenWhileSending, true, "the row leaves before the Mac answers")
        XCTAssertTrue(deleted)
        XCTAssertTrue(queue.isHidden("bot_travel", on: "mac_a"))
        XCTAssertNil(queue.failure)
        XCTAssertFalse(queue.isDeleting(key))
    }

    func testARefusedDeleteBringsTheBotBackAndSaysSo() async {
        let queue = AidenBotDeleteQueue()
        let deleted = await queue.delete(key, name: " Travel Desk ") { throw Refused() }
        XCTAssertFalse(deleted)
        XCTAssertFalse(queue.isHidden("bot_travel", on: "mac_a"), "nothing is lost: the Bot shows again")
        XCTAssertEqual(queue.failure, "Travel Desk wasn’t deleted. Please try again.")
    }

    func testACancelledDeleteBringsTheBotBackQuietly() async {
        let queue = AidenBotDeleteQueue()
        let deleted = await queue.delete(key, name: "Travel Desk") { throw CancellationError() }
        XCTAssertFalse(deleted)
        XCTAssertFalse(queue.isHidden("bot_travel", on: "mac_a"))
        XCTAssertNil(queue.failure)
    }

    func testASecondDeleteOfTheSameBotWhileTheFirstIsOnItsWayDoesNothing() async {
        let queue = AidenBotDeleteQueue()
        var calls = 0
        var release: CheckedContinuation<Void, Never>?
        let first = Task {
            await queue.delete(key, name: "Travel Desk") {
                calls += 1
                await withCheckedContinuation { release = $0 }
            }
        }
        while release == nil { await Task.yield() }
        XCTAssertTrue(queue.isDeleting(key))
        let second = await queue.delete(key, name: "Travel Desk") { calls += 1 }
        XCTAssertFalse(second)
        release?.resume()
        let firstResult = await first.value
        XCTAssertTrue(firstResult)
        XCTAssertEqual(calls, 1, "the Mac is asked once")
    }

    func testTheSameBotIdOnAnotherMacIsAnotherBot() async {
        let queue = AidenBotDeleteQueue()
        await queue.delete(key, name: "Travel Desk") {}
        XCTAssertFalse(queue.isHidden("bot_travel", on: "mac_b"))
        XCTAssertTrue(queue.isHidden("bot_travel", on: nil), "without a machine, any Mac's delete counts")
    }

    func testADeleteStartedForAClosingPageReportsWhenItEnds() async {
        let queue = AidenBotDeleteQueue()
        let outcome = await withCheckedContinuation { (done: CheckedContinuation<Bool, Never>) in
            queue.deleteInBackground(key, name: "Travel Desk", operation: { throw Refused() }) { done.resume(returning: $0) }
        }
        XCTAssertFalse(outcome)
        XCTAssertFalse(queue.isHidden("bot_travel", on: "mac_a"))
        XCTAssertNotNil(queue.failure)
    }
}
