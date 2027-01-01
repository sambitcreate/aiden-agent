import XCTest
@testable import AidenOnTheGo

/// Calls a fake computer holds until the test answers them, in any order.
@MainActor
final class AidenHeldCalls<Value: Sendable> {
    private var waiting: [Int: CheckedContinuation<Value, Error>] = [:]
    private(set) var count = 0

    func call() async throws -> Value {
        let index = count
        count += 1
        return try await withCheckedThrowingContinuation { waiting[index] = $0 }
    }

    /// Waits until `number` calls have arrived.
    func arrived(_ number: Int, file: StaticString = #filePath, line: UInt = #line) async {
        for _ in 0..<2_000 where count < number { await Task.yield() }
        for _ in 0..<200 where count < number { try? await Task.sleep(for: .milliseconds(5)) }
        if count < number { XCTFail("Only \(count) of \(number) calls arrived", file: file, line: line) }
    }

    func answer(_ index: Int, _ value: Value) { waiting.removeValue(forKey: index)?.resume(returning: value) }
    func refuse(_ index: Int, _ error: Error = URLError(.networkConnectionLost)) {
        waiting.removeValue(forKey: index)?.resume(throwing: error)
    }
}

@MainActor
private final class HeldApprovals: AidenApprovalSettingsTransport {
    let modeReads = AidenHeldCalls<AidenApprovalModeView>()
    let modeWrites = AidenHeldCalls<AidenApprovalModeView>()
    let ruleReads = AidenHeldCalls<AidenApprovalRulesView>()
    let pickerReads = AidenHeldCalls<AidenApprovalRulePicker>()
    let writes = AidenHeldCalls<AidenApprovalRulesView>()

    func approvalMode() async throws -> AidenApprovalModeView { try await modeReads.call() }
    func setApprovalMode(_ mode: AidenApprovalMode) async throws -> AidenApprovalModeView { try await modeWrites.call() }
    func approvalRules() async throws -> AidenApprovalRulesView { try await ruleReads.call() }
    func approvalRulePicker() async throws -> AidenApprovalRulePicker { try await pickerReads.call() }
    func addApprovalRule(_ request: AidenApprovalRuleAddRequest) async throws -> AidenApprovalRulesView { try await writes.call() }
    func changeApprovalRule(_ request: AidenApprovalRuleChangeRequest) async throws -> AidenApprovalRulesView { try await writes.call() }
    func removeApprovalRule(_ request: AidenApprovalRuleRemoveRequest) async throws -> AidenApprovalRulesView { try await writes.call() }
}

/// The Approvals page: its mode, its rules and what a rule can be about, when
/// reads and writes overlap, fail or are given up.
@MainActor
final class AidenApprovalMachineTests: XCTestCase {
    private func row(_ id: String, _ group: AidenApprovalRuleGroup = .allow) throws -> AidenApprovalRuleRow {
        let json: [String: Any] = [
            "ref": ["id": id], "group": group.rawValue, "title": id, "kind": "Tool",
            "scope": ["kind": "mac"], "decisions": ["allow", "ask", "block"],
        ]
        return try JSONDecoder().decode(AidenApprovalRuleRow.self, from: JSONSerialization.data(withJSONObject: json))
    }

    private func page(_ rows: AidenApprovalRuleRow...) -> AidenApprovalRulesView {
        AidenApprovalRulesView(rows: rows, unreadable: false)
    }

    private func picker() throws -> AidenApprovalRulePicker {
        try JSONDecoder().decode(AidenApprovalRulePicker.self, from: Data(#"{"options":[{"target":{"id":"t"},"label":"Send email","group":"Gmail"}]}"#.utf8))
    }

    private func view(_ mode: AidenApprovalMode) -> AidenApprovalModeView {
        AidenApprovalModeView(mode: mode, autoAvailable: true)
    }

    private func missing() throws -> Error {
        let body = try JSONDecoder().decode(
            AidenRemoteErrorEnvelope.Body.self,
            from: Data(#"{"code":"not_found","message":"Gone.","requestId":"r","retryable":false}"#.utf8)
        )
        return AidenRemoteClientError.server(statusCode: 404, body: body)
    }

    /// The page as it stands after its first read.
    private func loaded(_ rules: AidenApprovalRulesView) async -> (AidenApprovalSettingsModel, HeldApprovals) {
        let computer = HeldApprovals()
        let model = AidenApprovalSettingsModel(transport: computer)
        let load = Task { await model.load() }
        await computer.modeReads.arrived(1)
        await computer.ruleReads.arrived(1)
        computer.modeReads.answer(0, view(.ask))
        computer.ruleReads.answer(0, rules)
        await load.value
        return (model, computer)
    }

    // MARK: Mode

    func testAModeChosenDuringARefreshIsNotUndoneByTheOlderRead() async throws {
        let (model, computer) = await loaded(page())
        let refresh = Task { await model.load() }
        await computer.modeReads.arrived(2)
        await computer.ruleReads.arrived(2)

        let choice = Task { await model.setMode(.never) }
        await computer.modeWrites.arrived(1)
        computer.modeWrites.answer(0, view(.never))
        let changed = await choice.value
        XCTAssertTrue(changed)

        computer.modeReads.answer(1, view(.ask))
        computer.ruleReads.answer(1, page())
        await refresh.value
        XCTAssertEqual(model.mode?.mode, .never)
    }

    func testARefusedModeGoesBackAndSaysSo() async throws {
        let (model, computer) = await loaded(page())
        let choice = Task { await model.setMode(.never) }
        await computer.modeWrites.arrived(1)
        XCTAssertEqual(model.mode?.mode, .never, "The choice shows at once")
        XCTAssertTrue(model.isSavingMode)
        computer.modeWrites.refuse(0)
        let changed = await choice.value
        XCTAssertFalse(changed)
        XCTAssertEqual(model.mode?.mode, .ask)
        XCTAssertFalse(model.isSavingMode)
        XCTAssertEqual(model.errorMessage, "Couldn’t change approvals.")
    }

    func testAReadThatWorksClearsTheLastReadsFailure() async throws {
        let (model, computer) = await loaded(page())
        let failing = Task { await model.load() }
        await computer.modeReads.arrived(2)
        await computer.ruleReads.arrived(2)
        computer.modeReads.refuse(1)
        computer.ruleReads.answer(1, page())
        await failing.value
        XCTAssertNotNil(model.errorMessage)
        XCTAssertEqual(model.mode?.mode, .ask, "What was read before stays")

        let working = Task { await model.load() }
        await computer.modeReads.arrived(3)
        await computer.ruleReads.arrived(3)
        computer.modeReads.answer(2, view(.ask))
        computer.ruleReads.answer(2, page())
        await working.value
        XCTAssertNil(model.errorMessage)
    }

    // MARK: Rules

    func testTwoRefusedChangesAreBothUndoneWhenThePageCantBeReadAgain() async throws {
        let first = try row("first"), second = try row("second")
        let (model, computer) = await loaded(page(first, second))
        let one = Task { await model.change(first, to: .block) }
        await computer.writes.arrived(1)
        let two = Task { await model.change(second, to: .block) }
        await computer.writes.arrived(2)
        XCTAssertEqual(model.rows(in: .block).count, 2, "Both move at once")

        computer.writes.refuse(0)
        _ = await one.value
        computer.writes.refuse(1)
        await computer.ruleReads.arrived(2)
        computer.ruleReads.refuse(1)
        _ = await two.value

        XCTAssertEqual(model.rows(in: .allow).map(\.title), ["first", "second"])
        XCTAssertTrue(model.rows(in: .block).isEmpty)
        XCTAssertTrue(model.busyRefs.isEmpty)
    }

    func testTwoChangesGivenUpTogetherLeaveThePageAsItWas() async throws {
        let first = try row("first"), second = try row("second")
        let (model, computer) = await loaded(page(first, second))
        let one = Task { await model.change(first, to: .block) }
        await computer.writes.arrived(1)
        let two = Task { await model.remove(second) }
        await computer.writes.arrived(2)
        computer.writes.refuse(0, CancellationError())
        _ = await one.value
        computer.writes.refuse(1, CancellationError())
        _ = await two.value

        XCTAssertEqual(model.rules, page(first, second))
        XCTAssertNil(model.errorMessage, "Giving up isn't a failure")
    }

    func testAnAnswerKeepsALaterChangeThatIsStillOut() async throws {
        let first = try row("first"), second = try row("second")
        let (model, computer) = await loaded(page(first, second))
        let one = Task { await model.change(first, to: .block) }
        await computer.writes.arrived(1)
        let two = Task { await model.change(second, to: .ask) }
        await computer.writes.arrived(2)
        var answer = page(first, second)
        answer.rows[0].group = .block
        computer.writes.answer(0, answer)
        _ = await one.value
        XCTAssertEqual(model.rows(in: .ask).map(\.title), ["second"], "The newer move stays on screen")
        answer.rows[1].group = .ask
        computer.writes.answer(1, answer)
        _ = await two.value
        XCTAssertEqual(model.rules, answer)
    }

    func testARuleThatIsGoneWhenChangedLeavesThePageAndThePageIsReadAgain() async throws {
        let first = try row("first"), second = try row("second")
        let (model, computer) = await loaded(page(first, second))
        let change = Task { await model.change(first, to: .ask) }
        await computer.writes.arrived(1)
        computer.writes.refuse(0, try missing())
        await computer.ruleReads.arrived(2)
        XCTAssertEqual(model.rules, page(second))
        XCTAssertTrue(model.busyRefs.contains(first.ref), "Busy until the page has been read again")
        computer.ruleReads.answer(1, page(second))
        let changed = await change.value
        XCTAssertFalse(changed)
        XCTAssertTrue(model.busyRefs.isEmpty)
        XCTAssertNil(model.errorMessage)
    }

    func testAnAddedRuleAppearsOnlyInTheComputersAnswer() async throws {
        let added = try row("added", .ask)
        let option = try picker().options[0]
        let (model, computer) = await loaded(page())
        let add = Task { await model.add(option, decision: .ask) }
        await computer.writes.arrived(1)
        XCTAssertTrue(model.isAdding)
        XCTAssertEqual(model.rules, page())
        computer.writes.answer(0, page(added))
        let worked = await add.value
        XCTAssertTrue(worked)
        XCTAssertFalse(model.isAdding)
        XCTAssertEqual(model.rules, page(added))
    }

    // MARK: The mode machine

    private func modeMachine(_ events: AidenApprovalModeMachine.Event...) -> AidenApprovalModeMachine {
        var machine = AidenApprovalModeMachine()
        for event in events { _ = machine.handle(event) }
        return machine
    }

    func testTheModeMovesEachStateOneWay() {
        typealias Machine = AidenApprovalModeMachine
        let ask = view(.ask), never = view(.never)
        let unread = modeMachine()
        let first = modeMachine(.load)
        let ready = modeMachine(.load, .loaded(1, ask))
        let again = modeMachine(.load, .loaded(1, ask), .load)
        let unreadable = modeMachine(.load, .loadFailed(1))
        let saving = modeMachine(.load, .loaded(1, ask), .choose(.never))

        XCTAssertEqual(first.state, .reading(1, over: nil))
        XCTAssertNil(first.shown)
        XCTAssertEqual(again.state, .reading(2, over: ask))
        XCTAssertEqual(again.shown, ask)
        XCTAssertEqual(unreadable.state, .unreadable)
        XCTAssertEqual(saving.state, .saving(2, .never, from: ask))
        XCTAssertEqual(saving.shown, never)
        XCTAssertTrue(saving.isSaving)

        // Every state but a save starts a new read and keeps what shows.
        for var machine in [unread, first, ready, again, unreadable] {
            let shown = machine.shown
            let effects = machine.handle(.load)
            guard case .reading(let token, let over) = machine.state else { return XCTFail("Not reading") }
            XCTAssertEqual(effects, [.read(token)])
            XCTAssertEqual(over, shown)
        }
        var busy = saving
        XCTAssertEqual(busy.handle(.load), [])
        XCTAssertEqual(busy, saving)

        // An answer under another token changes nothing, and isn't a mistake.
        for start in [unread, first, ready, again, unreadable, saving] {
            for event in [Machine.Event.loaded(99, never), .loadFailed(99), .loadCancelled(99), .saved(99, never), .refused(99)] {
                var machine = start
                XCTAssertEqual(machine.handle(event), [])
                XCTAssertEqual(machine, start, "\(event)")
            }
        }
        XCTAssertEqual(AidenMachineTrace.take(from: Machine.self), [])

        func state(_ start: Machine, _ event: Machine.Event) -> Machine.State {
            var machine = start
            _ = machine.handle(event)
            return machine.state
        }
        XCTAssertEqual(state(first, .loadCancelled(1)), .unread)
        XCTAssertEqual(state(again, .loaded(2, never)), .ready(never))
        XCTAssertEqual(state(again, .loadFailed(2)), .ready(ask))
        XCTAssertEqual(state(again, .loadCancelled(2)), .ready(ask))
        XCTAssertEqual(state(saving, .saved(2, never)), .ready(never))
        XCTAssertEqual(state(saving, .refused(2)), .ready(ask))

        // A choice during a read drops the read.
        var chosen = again
        XCTAssertEqual(chosen.handle(.choose(.never)), [.save(3, .never)])
        XCTAssertEqual(chosen.handle(.loaded(2, ask)), [])
        XCTAssertEqual(chosen.shown, never)
    }

    func testTheModeRefusesAChoiceItCantSave() {
        typealias Machine = AidenApprovalModeMachine
        _ = AidenMachineTrace.take(from: Machine.self)
        let noAuto = AidenApprovalModeView(mode: .ask, autoAvailable: false)
        let starts: [(Machine, AidenApprovalMode, String)] = [
            (modeMachine(), .never, "unread"),
            (modeMachine(.load), .never, "reading"),
            (modeMachine(.load, .loadFailed(1)), .never, "unreadable"),
            (modeMachine(.load, .loaded(1, view(.ask))), .ask, "ready"),
            (modeMachine(.load, .loaded(1, noAuto)), .auto, "ready"),
            (modeMachine(.load, .loaded(1, view(.ask)), .choose(.never)), .auto, "saving"),
        ]
        for (start, mode, _) in starts {
            var machine = start
            XCTAssertEqual(machine.handle(.choose(mode)), [])
            XCTAssertEqual(machine, start)
        }
        let refusals = AidenMachineTrace.take(from: Machine.self)
        XCTAssertEqual(refusals.map(\.state), starts.map(\.2))
        XCTAssertEqual(Set(refusals.map(\.event)), ["choose"])
    }

    // MARK: The rules machine

    func testTheRulesMachineReadsAgainOnlyOnceEveryChangeIsAnswered() throws {
        let a = try row("a"), b = try row("b")
        var machine = AidenApprovalRulesMachine()
        XCTAssertEqual(machine.handle(.load), [.read(1)])
        XCTAssertEqual(machine.handle(.loaded(9, page(b))), [], "Another read's answer")
        XCTAssertNil(machine.shown)
        XCTAssertEqual(machine.handle(.loaded(1, page(a, b))), [])
        XCTAssertEqual(machine.shown, page(a, b))

        XCTAssertEqual(machine.handle(.change(.move(a.ref, .block))), [.send(1, .move(a.ref, .block))])
        XCTAssertEqual(machine.handle(.change(.remove(b.ref))), [.send(2, .remove(b.ref))])
        XCTAssertEqual(machine.shown?.rows.map(\.group), [.block])
        XCTAssertEqual(machine.handle(.refused(1)), [], "Not while another change is out")
        XCTAssertEqual(machine.state.read, .owed)
        XCTAssertEqual(machine.handle(.gone(2)), [.read(2)])
        XCTAssertEqual(machine.shown, page(a))
        XCTAssertEqual(machine.handle(.loadFailed(2)), [])
        XCTAssertEqual(machine.shown, page(a))
        for late in [AidenApprovalRulesMachine.Event.answered(1, page()), .gone(2), .refused(1), .cancelled(2), .loadFailed(2)] {
            let before = machine
            XCTAssertEqual(machine.handle(late), [])
            XCTAssertEqual(machine, before)
        }
    }

    func testAnOlderAnswerAfterANewerOneHasThePageReadAgain() throws {
        let a = try row("a"), b = try row("b")
        var machine = AidenApprovalRulesMachine()
        _ = machine.handle(.load)
        _ = machine.handle(.loaded(1, page(a, b)))
        _ = machine.handle(.change(.move(a.ref, .ask)))
        _ = machine.handle(.change(.move(b.ref, .ask)))
        var newest = page(a, b)
        newest.rows[1].group = .ask
        XCTAssertEqual(machine.handle(.answered(2, newest)), [])
        XCTAssertEqual(machine.handle(.answered(1, page(a, b))), [.read(2)])
        XCTAssertEqual(machine.shown, newest)
    }

    func testAReadFromBeforeAnAnsweredChangeIsNotUsed() throws {
        let a = try row("a")
        var machine = AidenApprovalRulesMachine()
        _ = machine.handle(.load)
        _ = machine.handle(.loaded(1, page(a)))
        _ = machine.handle(.load)
        _ = machine.handle(.change(.remove(a.ref)))
        _ = machine.handle(.answered(1, page()))
        XCTAssertEqual(machine.handle(.loaded(2, page(a))), [])
        XCTAssertEqual(machine.shown, page())
    }

    func testTheRulesMachineRefusesAChangeItCantMake() throws {
        _ = AidenMachineTrace.take(from: AidenApprovalRulesMachine.self)
        let a = try row("a"), b = try row("b")
        var machine = AidenApprovalRulesMachine()
        XCTAssertEqual(machine.handle(.change(.remove(a.ref))), [], "Nothing has been read")
        _ = machine.handle(.load)
        _ = machine.handle(.loaded(1, page(a)))
        XCTAssertEqual(machine.handle(.change(.remove(b.ref))), [], "Not on the page")
        _ = machine.handle(.change(.move(a.ref, .ask)))
        XCTAssertEqual(machine.handle(.change(.move(a.ref, .block))), [], "One change at a time for a rule")
        _ = machine.handle(.change(.add))
        XCTAssertEqual(machine.handle(.change(.add)), [], "One new rule at a time")
        XCTAssertEqual(machine.state.page.pending.count, 2)

        var broken = AidenApprovalRulesMachine()
        _ = broken.handle(.load)
        _ = broken.handle(.loaded(1, AidenApprovalRulesView(rows: [], unreadable: true)))
        XCTAssertEqual(broken.handle(.change(.add)), [], "The computer can't read its rules")
        XCTAssertEqual(AidenMachineTrace.take(from: AidenApprovalRulesMachine.self).map(\.event), Array(repeating: "change", count: 5))
    }

    // MARK: What a rule can be about

    func testAWorkingChoicesReadClearsItsOwnFailure() async throws {
        let (model, computer) = await loaded(page())
        let first = Task { await model.loadPicker() }
        await computer.pickerReads.arrived(1)
        computer.pickerReads.refuse(0)
        await first.value
        XCTAssertNil(model.picker)
        XCTAssertNotNil(model.pickerFailure, "The sheet can say so, and offer another try")
        let again = Task { await model.loadPicker() }
        await computer.pickerReads.arrived(2)
        computer.pickerReads.answer(1, try picker())
        await again.value
        XCTAssertEqual(model.picker, try picker())
        XCTAssertNil(model.errorMessage)
        XCTAssertNil(model.pickerFailure)
    }

    func testARefusedNewRuleIsSaidInItsSheetUntilItOpensAgain() async throws {
        let (model, computer) = await loaded(page())
        let add = Task { await model.add(try self.picker().options[0], decision: .ask) }
        await computer.writes.arrived(1)
        computer.writes.refuse(0)
        await computer.ruleReads.arrived(2)
        computer.ruleReads.answer(1, page())
        let added = try await add.value
        XCTAssertFalse(added)
        XCTAssertNotNil(model.addFailure)
        XCTAssertNil(model.errorMessage)
        model.beginAdding()
        XCTAssertNil(model.addFailure)
    }
}
