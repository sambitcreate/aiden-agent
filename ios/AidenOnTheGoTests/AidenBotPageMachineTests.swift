import XCTest

#if canImport(AidenOnTheGo)
    @testable import AidenOnTheGo
#else
    @testable import AidenAgent
#endif

/// The one entry point every machine here has, so the two promises they share
/// are checked the same way for each.
private protocol BotPageMachine: Equatable {
    associatedtype Event
    associatedtype Effect: Equatable
    mutating func handle(_ event: Event) -> [Effect]
}

extension AidenBotAllowedMachine: BotPageMachine {}

private extension XCTestCase {
    /// Nothing changes, and it isn't worth a trace.
    func expectIgnored<Machine: BotPageMachine>(
        _ events: [Machine.Event], in states: KeyValuePairs<String, Machine>, file: StaticString = #filePath, line: UInt = #line
    ) {
        _ = AidenMachineTrace.take(from: Machine.self)
        for (name, start) in states {
            for event in events {
                var machine = start
                XCTAssertEqual(machine.handle(event), [], "\(event) in \(name)", file: file, line: line)
                XCTAssertEqual(machine, start, "\(event) in \(name)", file: file, line: line)
            }
        }
        XCTAssertEqual(AidenMachineTrace.take(from: Machine.self), [], file: file, line: line)
    }

    /// An event the state doesn't allow: nothing changes, and it is traced.
    func expectRefused<Machine: BotPageMachine>(
        _ event: Machine.Event, _ eventName: String, in states: KeyValuePairs<String, Machine>, file: StaticString = #filePath, line: UInt = #line
    ) {
        for (name, start) in states {
            _ = AidenMachineTrace.take(from: Machine.self)
            var machine = start
            XCTAssertEqual(machine.handle(event), [], "\(eventName) in \(name)", file: file, line: line)
            XCTAssertEqual(machine, start, "\(eventName) in \(name)", file: file, line: line)
            XCTAssertEqual(
                AidenMachineTrace.take(from: Machine.self),
                [.init(machine: String(describing: Machine.self), state: name, event: eventName)], file: file, line: line
            )
        }
    }
}

private extension BotPageMachine {
    func after(_ events: Event...) -> Self {
        var machine = self
        events.forEach { _ = machine.handle($0) }
        return machine
    }
}

// MARK: - Allowed without asking

final class AidenBotAllowedMachineTests: XCTestCase {
    private typealias Machine = AidenBotAllowedMachine

    private func entry(_ id: String) throws -> AidenBotAllowedEntry {
        try JSONDecoder.aidenRemote().decode(AidenBotAllowedEntry.self, from: Data("""
        {"id":"\(id)","kind":"rule","what":"Read pages","addedAt":"2026-11-03T12:00:00.000Z","uses":0}
        """.utf8))
    }

    private func states() throws -> KeyValuePairs<String, Machine> {
        let rows = [try entry("a"), try entry("b")]
        let loaded = Machine().after(.asked, .answered(1, rows))
        return [
            "cold": Machine(), "loading": Machine().after(.asked), "loaded": loaded,
            "removing": loaded.after(.removeAsked("a")), "failed": Machine().after(.asked, .failed(1)),
        ]
    }

    func testAnOldTokenChangesNothingInAnyState() throws {
        expectIgnored([.answered(99, []), .failed(99), .stopped(99)], in: try states())
    }

    func testRemovingNeedsAListAndOneRemovalAtATime() throws {
        let all = Dictionary(uniqueKeysWithValues: try states().map { ($0.key, $0.value) })
        expectRefused(.removeAsked("a"), "removeAsked", in: [
            "cold": all["cold"]!, "loading": all["loading"]!, "removing": all["removing"]!, "failed": all["failed"]!,
        ])
        expectIgnored([.removeAsked("unknown")], in: ["loaded": all["loaded"]!])
    }

    func testTheListStaysThroughEveryWayAReadCanEnd() throws {
        let rows = [try entry("a")]
        var machine = Machine()
        XCTAssertEqual(machine.handle(.asked), [.load(1)])
        XCTAssertTrue(machine.isLoading)
        XCTAssertEqual(machine.handle(.answered(1, rows)), [])
        XCTAssertEqual(machine.state, .loaded(rows))
        XCTAssertEqual(machine.after(.asked).state, .loading(2, over: rows))
        XCTAssertEqual(machine.after(.asked, .stopped(2)).state, .loaded(rows))
        XCTAssertEqual(machine.after(.asked, .failed(2)).state, .failed(.load, over: rows))
        XCTAssertEqual(Machine().after(.asked, .stopped(1)).state, .cold)
        XCTAssertEqual(machine.after(.cleared).state, .cold)
    }

    func testAnEntryStaysListedUntilTheMacAgrees() throws {
        let rows = [try entry("a"), try entry("b")]
        var machine = Machine().after(.asked, .answered(1, rows))
        XCTAssertEqual(machine.handle(.removeAsked("a")), [.remove("a", 2)])
        XCTAssertEqual(machine.entries, rows)
        XCTAssertEqual(machine.removing, "a")
        XCTAssertEqual(machine.after(.answered(2, [rows[1]])).state, .loaded([rows[1]]))
        XCTAssertEqual(machine.after(.stopped(2)).state, .loaded(rows))
        var failed = machine.after(.failed(2))
        XCTAssertEqual(failed.state, .failed(.remove, over: rows))
        XCTAssertEqual(failed.handle(.removeAsked("a")), [.remove("a", 3)], "it can be tried again")
        // A read takes over: the removal's late answer is not for this list.
        XCTAssertEqual(machine.after(.asked, .answered(2, [])).state, .loading(3, over: rows))
    }
}
