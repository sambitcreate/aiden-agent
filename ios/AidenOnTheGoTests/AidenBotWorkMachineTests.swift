import XCTest

#if canImport(AidenOnTheGo)
    @testable import AidenOnTheGo
#else
    @testable import AidenAgent
#endif

extension AidenBotFileDocumentMachine: BotPageMachine {}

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
