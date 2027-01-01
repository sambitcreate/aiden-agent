import XCTest

#if canImport(AidenOnTheGo)
    @testable import AidenOnTheGo
#else
    @testable import AidenAgent
#endif

extension AidenBotFileDocumentMachine: BotPageMachine {}
extension AidenBotChatToolsMachine: BotPageMachine {}

// MARK: - A Bot's file

final class AidenBotFileDocumentMachineTests: XCTestCase {
    private typealias Machine = AidenBotFileDocumentMachine

    private func file(_ id: String = "notes", _ content: String = "Words", version: String = "1") -> AidenWorkspaceFileDocument {
        // Every value here is built from literals.
        try! JSONDecoder().decode(AidenWorkspaceFileDocument.self, from: JSONSerialization.data(withJSONObject: [
            "id": "file_\(String(repeating: id == "notes" ? "N" : "P", count: 43))", "displayPath": "\(id).md",
            "content": content, "version": version, "truncated": false,
        ] as [String: Any]))
    }

    private let why = AidenBotFileDocumentMachine.Notice(message: "No")
    private var opening: Machine { Machine().after(.openAsked(fileID: "notes")) }
    private var editing: Machine { opening.after(.read(1, file())) }
    private var saving: Machine { editing.after(.edited("Mine"), .saveAsked) }
    private var reloading: Machine { editing.after(.edited("Mine"), .reloadAsked) }

    func testAFailureKeepsTheWordsAndOnlyAReloadReplacesThem() {
        let conflict = Machine.Notice(message: "Changed", offersReload: true)
        let failed = saving.after(.failed(2, conflict))
        XCTAssertEqual(failed.editing?.draft, "Mine")
        XCTAssertEqual(failed.notice, conflict)
        XCTAssertNil(failed.after(.noticeDismissed).notice)
        var machine = failed
        XCTAssertEqual(machine.handle(.reloadAsked), [.read(3, fileID: file().id)])
        XCTAssertNil(machine.notice)
        XCTAssertEqual(machine.after(.failed(3, why)).editing?.draft, "Mine")
        XCTAssertEqual(machine.after(.stopped(3)).editing?.draft, "Mine")
        XCTAssertEqual(machine.after(.read(3, file("notes", "Theirs"))).editing?.draft, "Theirs")
    }

    func testOneThingAtATimeForAnOpenFile() {
        expectRefused(.saveAsked, "saveAsked", in: ["closed": Machine(), "opening": opening, "editing": saving])
        expectRefused(.saveAsked, "saveAsked", in: ["editing": reloading])
        expectRefused(.reloadAsked, "reloadAsked", in: ["closed": Machine(), "opening": opening, "editing": saving])
        expectRefused(.edited("x"), "edited", in: ["closed": Machine(), "opening": opening])
    }

    func testAFileThatWontOpenLeavesNothingOpen() {
        let failed = opening.after(.failed(1, why))
        XCTAssertEqual(failed.state, .closed)
        XCTAssertEqual(failed.notice, why)
        XCTAssertEqual(opening.after(.stopped(1)).state, .closed)
    }

    func testClosingDropsTheFileButNotOneTappedSince() {
        XCTAssertEqual(saving.after(.closed).state, .closed)
        XCTAssertNil(saving.after(.closed, .saved(2, file())).editing)
        expectIgnored([.closed], in: ["closed": Machine(), "opening": opening])
        XCTAssertEqual(saving.after(.accessEnded).state, .closed)
    }
}

// MARK: - What a Bot's chat can use

final class AidenBotChatToolsMachineTests: XCTestCase {
    private typealias Machine = AidenBotChatToolsMachine

    private let context = AidenRemoteRequestContext(instanceId: "studio", deviceId: "phone", generation: 1)

    private func live() throws -> Machine {
        Machine().after(.asked, .loaded(1, try BotPageFixtures.bot(), try BotPageFixtures.catalog(revision: "live"), context))
    }

    private func copy() throws -> Machine.Shown {
        .init(bot: try BotPageFixtures.bot(["name": "Older"]), catalog: try BotPageFixtures.catalog(revision: "older"))
    }

    func testAnOldTokenChangesNothingInAnyState() throws {
        let bot = try BotPageFixtures.bot()
        let catalog = try BotPageFixtures.catalog(revision: "other")
        let failed = try live().after(.asked, .failed(2, "No"))
        expectIgnored(
            [.savedCopy(99, try copy()), .loaded(99, bot, catalog, context), .failed(99, "No"), .stopped(99), .revoked(99)],
            in: ["none": Machine(), "loading": Machine().after(.asked), "live": try live(), "failed": failed]
        )
    }

    /// The phone kept nothing for this Bot: what shows isn't taken away.
    func testAnEmptySavedCopyTakesNothingAway() throws {
        let failed = try live().after(.asked, .failed(2, "No"), .asked, .savedCopy(3, .init()))
        XCTAssertNotNil(failed.shown.bot)
        XCTAssertNotNil(failed.shown.catalog)
    }

    func testAFailureKeepsTheBotButIsNoLongerTheComputersWord() throws {
        let failed = try live().after(.asked, .failed(2, "No"))
        XCTAssertNotNil(failed.shown.bot)
        XCTAssertNil(failed.liveContext)
        XCTAssertEqual(failed.failure, "No")
        XCTAssertNil(failed.after(.asked).failure, "nothing is wrong while it is being tried again")
        XCTAssertEqual(failed.after(.asked, .stopped(3)).failure, "No")
    }

    func testAReadCalledOffLeavesWhatShowed() throws {
        XCTAssertEqual(try live().after(.asked, .stopped(2)).state, try live().state)
        XCTAssertEqual(try live().after(.asked, .revoked(2)).state, .settled(.none))
        XCTAssertEqual(try live().after(.reset).state, .settled(.none))
    }
}
