import XCTest
@testable import AidenOnTheGo

/// The machines behind Scheduled: what each event does in each state.
@MainActor
final class AidenScheduledMachineTests: XCTestCase {
    // MARK: The list

    func testAListReadFromBeforeAChangeIsReadOnceMore() {
        typealias Machine = AidenScheduledListMachine
        var machine = Machine()
        XCTAssertEqual(machine.handle(.changed), [], "Nothing is out")
        XCTAssertEqual(machine.handle(.load), [.read(1)])
        XCTAssertEqual(machine.handle(.load), [.join])
        XCTAssertEqual(machine.handle(.answered(1)), [.adopt])

        XCTAssertEqual(machine.handle(.changed), [])
        XCTAssertEqual(machine.state, .reading(1, isStale: true))
        XCTAssertEqual(machine.handle(.load), [.join])
        XCTAssertEqual(machine.handle(.answered(1)), [.read(2)])
        for late in [Machine.Event.answered(1), .ended(1)] {
            XCTAssertEqual(machine.handle(late), [])
            XCTAssertEqual(machine.state, .reading(2, isStale: false))
        }
        XCTAssertEqual(machine.handle(.answered(2)), [.adopt])
        XCTAssertEqual(machine.handle(.ended(2)), [])
        XCTAssertEqual(machine.state, .idle)
        for late in [Machine.Event.answered(2), .ended(2)] {
            XCTAssertEqual(machine.handle(late), [])
            XCTAssertEqual(machine.state, .idle)
        }
    }

    // MARK: A switch

    func testASwitchSavesOneFlipAtATimeAndEndsOnTheLast() {
        typealias Machine = AidenScheduledSwitchMachine
        func run(_ start: Machine, _ event: Machine.Event) -> (Machine.State, [Machine.Effect]) {
            var machine = start
            let effects = machine.handle(event)
            return (machine.state, effects)
        }
        let settled = Machine()
        var saving = Machine()
        _ = saving.handle(.flip(false, stored: true, revision: "r1"))
        var flippedBack = saving
        _ = flippedBack.handle(.flip(true, stored: true, revision: "r1"))
        func state(_ sent: Bool, _ wanted: Bool) -> Machine.State { .saving(.init(base: "r1", sent: sent, wanted: wanted)) }

        XCTAssertTrue(run(settled, .flip(true, stored: true, revision: "r1")) == (.settled, []))
        XCTAssertTrue(run(settled, .flip(false, stored: true, revision: "r1")) == (state(false, false), [.send(false)]))
        XCTAssertTrue(run(saving, .flip(true, stored: true, revision: "r1")) == (state(false, true), []))
        XCTAssertTrue(run(saving, .answered(false)) == (.settled, [.ended(landed: true)]))
        XCTAssertTrue(run(saving, .answered(true)) == (.settled, [.ended(landed: true), .reload]))
        XCTAssertTrue(run(flippedBack, .answered(false)) == (state(true, true), [.send(true)]), "The revision it began on stays")
        XCTAssertTrue(run(flippedBack, .answered(true)) == (.settled, [.ended(landed: true), .reload]))
        for start in [saving, flippedBack] {
            XCTAssertTrue(run(start, .gone) == (.settled, [.ended(landed: true)]))
            XCTAssertTrue(run(start, .failed) == (.settled, [.ended(landed: false)]))
        }
        XCTAssertEqual(AidenMachineTrace.take(from: Machine.self), [])
        for event in [Machine.Event.answered(true), .gone, .failed] {
            XCTAssertTrue(run(settled, event) == (.settled, []))
        }
        XCTAssertEqual(AidenMachineTrace.take(from: Machine.self).map(\.event), ["answered", "gone", "failed"])
    }

    // MARK: What the editor offers

    func testConnectorsCountOnlyFromTheLastReadThatWorked() {
        typealias Machine = AidenScheduledInventoryMachine
        let old = AidenModelCatalog(providers: [], defaults: ["providerId": "old"])
        let new = AidenModelCatalog(providers: [], defaults: ["providerId": "new"])
        let servers = [AidenScheduledMcpServer(id: "s", name: "Files")]
        func machine(_ events: Machine.Event...) -> Machine {
            var machine = Machine()
            for event in events { machine.handle(event) }
            return machine
        }
        let unavailable = machine()
        let loading = machine(.load)
        let current = machine(.load, .loaded(old, servers))
        let reloading = machine(.load, .loaded(old, servers), .load)
        let stale = machine(.load, .loaded(old, servers), .failed)
        XCTAssertEqual(current.servers, servers)
        XCTAssertTrue(current.isCurrent)
        for state in [reloading, stale] {
            XCTAssertEqual(state.catalog, old, "The models stay")
            XCTAssertEqual(state.servers, [])
            XCTAssertFalse(state.isCurrent)
        }
        func state(_ start: Machine, _ event: Machine.Event) -> Machine.State {
            var machine = start
            machine.handle(event)
            return machine.state
        }
        XCTAssertEqual(state(stale, .load), .loading(old))
        XCTAssertEqual(state(unavailable, .load), .loading(nil))
        XCTAssertEqual(state(loading, .load), .loading(nil))
        XCTAssertEqual(state(loading, .failed), .unavailable)
        XCTAssertEqual(state(unavailable, .failed), .unavailable)
        XCTAssertEqual(state(stale, .failed), .stale(old))
        XCTAssertEqual(state(reloading, .failed), .stale(old))
        XCTAssertEqual(state(reloading, .loaded(new, [])), .current(new, []))
        for start in [unavailable, loading, current, reloading, stale] {
            XCTAssertEqual(state(start, .lostAccess), .unavailable)
        }
        XCTAssertEqual(AidenMachineTrace.take(from: Machine.self), [])
        for start in [unavailable, current, stale] { XCTAssertEqual(state(start, .loaded(new, servers)), start.state) }
        XCTAssertEqual(AidenMachineTrace.take(from: Machine.self).map(\.state), ["unavailable", "current", "stale"])
    }

    // MARK: Next run times

    func testTheNextRunTimesMoveEachStateOneWay() {
        typealias Machine = AidenScheduledPreviewMachine
        func machine(_ events: Machine.Event...) -> Machine {
            var machine = Machine()
            for event in events { _ = machine.handle(event) }
            return machine
        }
        let old = [Date(timeIntervalSince1970: 1)], new = [Date(timeIntervalSince1970: 2)]
        let none = machine()
        let loading = machine(.preview)
        let shown = machine(.preview, .answered(1, old))
        let again = machine(.preview, .answered(1, old), .preview)
        XCTAssertEqual(again.state, .loading(2, over: old))
        func run(_ start: Machine, _ event: Machine.Event) -> (Machine.State, [Machine.Effect]) {
            var machine = start
            let effects = machine.handle(event)
            return (machine.state, effects)
        }
        XCTAssertTrue(run(none, .preview) == (.loading(1, over: []), [.read(1)]))
        XCTAssertTrue(run(again, .preview) == (.loading(3, over: old), [.read(3)]))
        XCTAssertTrue(run(none, .drop) == (.none, []))
        XCTAssertTrue(run(shown, .drop) == (.none, []))
        XCTAssertTrue(run(loading, .drop) == (.none, [.cancel]))
        XCTAssertTrue(run(again, .drop) == (.none, [.cancel]))
        XCTAssertTrue(run(again, .answered(2, new)) == (.shown(new), []))
        XCTAssertTrue(run(again, .failed(2)) == (.shown(old), []))
        XCTAssertTrue(run(loading, .failed(1)) == (.none, []))
        for start in [none, loading, shown, again] {
            for event in [Machine.Event.answered(99, new), .failed(99)] { XCTAssertTrue(run(start, event) == (start.state, [])) }
        }
    }

    func testAChangedScheduleDropsTheTimesAskedForTheOldOne() async {
        let model = AidenScheduledPreviewModel()
        let calls = AidenHeldCalls<[Date]>()
        var failures: [String] = []
        model.preview({ try await calls.call() }, failed: { failures.append($0) })
        await calls.arrived(1)
        model.drop()
        XCTAssertFalse(model.isLoading)
        model.preview({ try await calls.call() }, failed: { failures.append($0) })
        await calls.arrived(2)
        calls.refuse(0)
        await Task.yield()
        XCTAssertTrue(model.isLoading, "The old one's end isn't this one's")
        let dates = [Date(timeIntervalSince1970: 5)]
        calls.answer(1, dates)
        await settle { model.dates == dates }
        XCTAssertEqual(model.dates, dates)
        XCTAssertFalse(model.isLoading)
        XCTAssertEqual(failures, [])

        model.preview({ try await calls.call() }, failed: { failures.append($0) })
        await calls.arrived(3)
        calls.refuse(2)
        await settle { !failures.isEmpty }
        XCTAssertEqual(failures.count, 1)
        XCTAssertEqual(model.dates, dates)
    }

    // MARK: Past runs

    func testNoRunsIsSaidOnlyOnceTheComputerHasSaidSo() async {
        let runs = AidenComputerReadingModel<[AidenScheduledRun]>()
        let calls = AidenHeldCalls<[AidenScheduledRun]>()
        let first = Task { await runs.load(from: "task") { try await calls.call() } }
        await calls.arrived(1)
        XCTAssertNil(runs.value, "Still being read, which isn't the same as none")
        calls.refuse(0)
        await first.value
        XCTAssertNil(runs.value)
        XCTAssertNotNil(runs.failure)
        let again = Task { await runs.load(from: "task") { try await calls.call() } }
        await calls.arrived(2)
        calls.answer(1, [])
        await again.value
        XCTAssertEqual(runs.value, [])
        XCTAssertNil(runs.failure)
    }

    // MARK: The chat that sets a task up

    func testAStartMovesEachStateOneWay() {
        typealias Machine = AidenScheduledChatStartMachine
        var machine = Machine()
        XCTAssertEqual(machine.handle(.cancel), [])
        XCTAssertEqual(machine.handle(.ended(1, failure: "No")), [])
        XCTAssertEqual(machine.handle(.start), [.open(1)])
        XCTAssertEqual(AidenMachineTrace.take(from: Machine.self), [])
        XCTAssertEqual(machine.handle(.start), [])
        XCTAssertEqual(AidenMachineTrace.take(from: Machine.self).map(\.event), ["start"])
        XCTAssertEqual(machine.handle(.cancel), [.giveUp])
        XCTAssertEqual(machine.handle(.start), [.open(2)])
        XCTAssertEqual(machine.handle(.ended(1, failure: "No")), [])
        XCTAssertEqual(machine.state, .starting(2))
        XCTAssertEqual(machine.handle(.ended(2, failure: "No")), [.say("No")])
        XCTAssertEqual(machine.state, .idle)
        _ = machine.handle(.start)
        XCTAssertEqual(machine.handle(.ended(3, failure: nil)), [])
        XCTAssertEqual(machine.state, .idle)
    }

    func testAStartGivenUpDoesntEndTheNextOne() async {
        let start = AidenScheduledChatStart()
        let calls = AidenHeldCalls<String>()
        var said: [String] = []
        let open: @MainActor () async -> String? = { try? await calls.call() }
        let first = start.start(open, say: { said.append($0) })
        await calls.arrived(1)
        XCTAssertNil(start.start(open, say: { said.append($0) }), "One at a time")
        start.cancel()
        XCTAssertFalse(start.isStarting)
        let second = start.start(open, say: { said.append($0) })
        await calls.arrived(2)
        calls.answer(0, "The first failed")
        await first?.value
        XCTAssertTrue(start.isStarting)
        XCTAssertEqual(said, [])
        calls.answer(1, "The second failed")
        await second?.value
        XCTAssertFalse(start.isStarting)
        XCTAssertEqual(said, ["The second failed"])
    }

    private func settle(_ condition: () -> Bool) async {
        let deadline = ContinuousClock.now + .seconds(5)
        while !condition(), ContinuousClock.now < deadline { try? await Task.sleep(for: .milliseconds(5)) }
    }
}
