import XCTest
@testable import AidenOnTheGo

@MainActor
private final class HeldSpeech: AidenSpeechModelsTransport {
    let reads = AidenHeldCalls<AidenSpeechStatus>()
    let changes = AidenHeldCalls<AidenSpeechStatus>()
    private(set) var asked: [String] = []

    func speechStatus() async throws -> AidenSpeechStatus { try await reads.call() }
    func downloadSpeechModel(_ id: String) async throws -> AidenSpeechStatus { try await change("download \(id)") }
    func cancelSpeechModelDownload(_ id: String) async throws -> AidenSpeechStatus { try await change("cancel \(id)") }
    func selectSpeechModel(_ id: String) async throws -> AidenSpeechStatus { try await change("use \(id)") }

    private func change(_ what: String) async throws -> AidenSpeechStatus {
        asked.append(what)
        return try await changes.call()
    }
}

/// The reads and saves behind Settings and the pages under it, when they
/// overlap, fail or are given up.
@MainActor
final class AidenSettingsMachineTests: XCTestCase {
    // MARK: Speech models

    private func speech(_ percentage: Int?, selected: String? = nil) -> AidenSpeechStatus {
        AidenSpeechStatus(
            engine: AidenSpeechEngine(ready: true, error: nil),
            selectedModelId: selected,
            models: [AidenSpeechModel(
                id: "small", name: "Small", description: "", sizeLabel: "1 MB", languagesLabel: "English",
                recommended: true, installed: percentage == nil,
                download: percentage.map { AidenSpeechDownload(id: "small", percentage: $0, phase: "download", status: "downloading", error: nil) }
            )],
            input: AidenSpeechInputContract(encoding: "pcm", sampleRate: 1, channels: 1, maximumSeconds: 1, partialResults: false)
        )
    }

    private func speechModel(_ computer: HeldSpeech) -> AidenSpeechModelsModel {
        AidenSpeechModelsModel(interval: .milliseconds(1)) { computer }
    }

    private func loadedSpeech(_ status: AidenSpeechStatus) async -> (AidenSpeechModelsModel, HeldSpeech) {
        let computer = HeldSpeech()
        let model = speechModel(computer)
        let load = Task { await model.load() }
        await computer.reads.arrived(1)
        XCTAssertTrue(model.isLoading)
        computer.reads.answer(0, status)
        await load.value
        return (model, computer)
    }

    func testADownloadIsFollowedUntilItEnds() async {
        let (model, computer) = await loadedSpeech(speech(10))
        let follow = Task { await model.follow() }
        await computer.reads.arrived(2)
        computer.reads.answer(1, speech(40))
        await computer.reads.arrived(3)
        XCTAssertEqual(model.status, speech(40))
        computer.reads.answer(2, speech(nil))
        await follow.value
        XCTAssertEqual(model.downloads, [])
        XCTAssertEqual(computer.reads.count, 3)
    }

    func testADownloadIsStillFollowedAfterAPercentageThatDidntMove() async {
        let (model, computer) = await loadedSpeech(speech(10))
        let follow = Task { await model.follow() }
        await computer.reads.arrived(2)
        computer.reads.answer(1, speech(10))
        await computer.reads.arrived(3)
        computer.reads.answer(2, speech(nil))
        await follow.value
        XCTAssertEqual(model.status, speech(nil))
    }

    func testADownloadIsStillFollowedAfterOneReadFails() async {
        let (model, computer) = await loadedSpeech(speech(10))
        let follow = Task { await model.follow() }
        await computer.reads.arrived(2)
        computer.reads.refuse(1)
        await computer.reads.arrived(3)
        XCTAssertNotNil(model.failure)
        XCTAssertEqual(model.status, speech(10), "The models stay on the page")
        computer.reads.answer(2, speech(nil))
        await follow.value
        XCTAssertNil(model.failure)
    }

    func testASlowReadDoesntPutACancelledDownloadBack() async {
        let (model, computer) = await loadedSpeech(speech(10))
        let read = Task { await model.load() }
        await computer.reads.arrived(2)
        let cancel = Task { await model.apply(.cancelDownload("small")) }
        await computer.changes.arrived(1)
        XCTAssertEqual(model.change, .cancelDownload("small"))
        computer.changes.answer(0, speech(nil))
        await cancel.value
        computer.reads.answer(1, speech(11))
        await read.value
        XCTAssertEqual(model.status, speech(nil))
        XCTAssertEqual(computer.asked, ["cancel small"])
    }

    func testSpeechModelsMoveEachStateOneWay() {
        typealias Machine = AidenSpeechModelsMachine
        func machine(_ events: Machine.Event...) -> Machine {
            var machine = Machine()
            for event in events { _ = machine.handle(event) }
            return machine
        }
        let old = speech(10), new = speech(nil)
        let unread = machine()
        let first = machine(.load)
        let failed = machine(.load, .failed(1, "No"))
        let shown = machine(.load, .answered(1, old))
        let reading = machine(.load, .answered(1, old), .load)
        let changing = machine(.load, .answered(1, old), .change(.select("small")))
        XCTAssertEqual(first.state, .unread(.read(1), failure: nil))
        XCTAssertEqual(failed.state, .unread(nil, failure: "No"))
        XCTAssertEqual(reading.state, .shown(old, .read(2), failure: nil))
        XCTAssertEqual(changing.state, .shown(old, .change(2, .select("small")), failure: nil))

        for var start in [unread, first, failed, shown, reading] {
            let before = start
            XCTAssertEqual(start.handle(.load).count, 1)
            XCTAssertEqual(start.status, before.status)
            XCTAssertEqual(start.failure, before.failure)
        }
        var busy = changing
        XCTAssertEqual(busy.handle(.load), [])
        XCTAssertEqual(busy, changing)

        for start in [unread, first, failed, shown, reading, changing] {
            for event in [Machine.Event.answered(99, new), .failed(99, "No"), .cancelled(99)] {
                var machine = start
                XCTAssertEqual(machine.handle(event), [])
                XCTAssertEqual(machine, start)
            }
        }
        XCTAssertEqual(AidenMachineTrace.take(from: Machine.self), [])

        func state(_ start: Machine, _ event: Machine.Event) -> Machine.State {
            var machine = start
            _ = machine.handle(event)
            return machine.state
        }
        XCTAssertEqual(state(first, .cancelled(1)), .unread(nil, failure: nil))
        XCTAssertEqual(state(reading, .failed(2, "No")), .shown(old, nil, failure: "No"))
        XCTAssertEqual(state(reading, .cancelled(2)), .shown(old, nil, failure: nil))
        XCTAssertEqual(state(changing, .answered(2, new)), .shown(new, nil, failure: nil))
        XCTAssertEqual(state(reading, .change(.download("small"))), .shown(old, .change(3, .download("small")), failure: nil))
        for start in [unread, first, failed] {
            XCTAssertEqual(state(start, .change(.select("small"))), start.state)
        }
        XCTAssertEqual(AidenMachineTrace.take(from: Machine.self).map(\.state), ["unread", "unread", "unread"])
    }

    // MARK: A reading from the selected computer

    func testAReadingStaysWhileItsComputerIsAskedAgainAndWhenThatFails() async {
        let model = AidenComputerReadingModel<Int>()
        let calls = AidenHeldCalls<Int>()
        let first = Task { await model.load(from: "a") { try await calls.call() } }
        await calls.arrived(1)
        XCTAssertTrue(model.isLoading)
        XCTAssertNil(model.value)
        calls.answer(0, 7)
        await first.value
        XCTAssertEqual(model.value, 7)

        let second = Task { await model.load(from: "a") { try await calls.call() } }
        await calls.arrived(2)
        XCTAssertEqual(model.value, 7)
        calls.refuse(1)
        await second.value
        XCTAssertEqual(model.value, 7)
        XCTAssertNotNil(model.failure)

        await model.load(from: "a", nil)
        XCTAssertEqual(model.failure, AidenComputerReadingModel<Int>.notConnected)
    }

    func testAnotherComputersFailureAndValueDontCarryOver() async {
        let model = AidenComputerReadingModel<Int>()
        let calls = AidenHeldCalls<Int>()
        await model.load(from: "a", nil)
        XCTAssertNotNil(model.failure)
        let other = Task { await model.load(from: "b") { try await calls.call() } }
        await calls.arrived(1)
        XCTAssertNil(model.failure, "The first computer's failure isn't this one's")
        XCTAssertTrue(model.isLoading)
        calls.answer(0, 1)
        await other.value

        let back = Task { await model.load(from: "a") { try await calls.call() } }
        await calls.arrived(2)
        XCTAssertNil(model.value)
        calls.refuse(1, CancellationError())
        await back.value
        XCTAssertNil(model.failure, "A read that was given up isn't a failure")
        XCTAssertFalse(model.isLoading)
    }

    func testAnAnswerFromTheLastComputerIsDropped() async {
        let model = AidenComputerReadingModel<Int>()
        let calls = AidenHeldCalls<Int>()
        let old = Task { await model.load(from: "a") { try await calls.call() } }
        await calls.arrived(1)
        let new = Task { await model.load(from: "b") { try await calls.call() } }
        await calls.arrived(2)
        calls.answer(1, 2)
        await new.value
        calls.answer(0, 1)
        await old.value
        XCTAssertEqual(model.value, 2)
    }

    // MARK: Adding a provider

    private func form(_ name: String = "Home") -> AidenProviderCreation {
        AidenProviderCreation(
            label: name, baseUrl: "https://example.invalid/v1", kind: "openai", deployment: "hosted", needsKey: true,
            apiKey: "placeholder", models: [AidenProviderCreationModel(id: "m", vision: false, reasoning: false, toolCall: true)]
        )
    }

    func testARetryOfTheSameFormKeepsItsRequestKeyAndAChangedOneDoesnt() async {
        let model = AidenProviderCreationForm()
        var keys: [UUID] = []
        let refuse: AidenProviderCreationForm.Sender = { _, key in keys.append(key); throw URLError(.timedOut) }
        await model.save(form(), with: refuse)
        XCTAssertEqual(model.message, AidenProviderCreationForm.failed)
        XCTAssertFalse(model.isSaving)
        await model.save(form(), with: refuse)
        await model.save(form("Work"), with: refuse)
        XCTAssertEqual(keys.count, 3)
        XCTAssertEqual(keys[0], keys[1])
        XCTAssertNotEqual(keys[1], keys[2])
        XCTAssertNil(model.saved, "The sheet stays open")
    }

    func testSavingWithNoComputerKeepsTheFormAndSaysSo() async {
        let model = AidenProviderCreationForm()
        var wipes = 0
        model.forgetKey = { wipes += 1 }
        await model.save(form(), with: nil)
        XCTAssertNil(model.saved, "The sheet, and what was typed, stay")
        XCTAssertEqual(wipes, 0)
        XCTAssertEqual(model.message, AidenProviderCreationForm.notConnected)
    }

    func testTheAPIKeyIsForgottenHoweverTheSheetEnds() async {
        for saves in [true, false] {
            let model = AidenProviderCreationForm()
            var wipes = 0
            model.forgetKey = { wipes += 1 }
            if saves { await model.save(form()) { _, _ in } } else { model.leave() }
            XCTAssertEqual(model.saved, saves)
            XCTAssertEqual(wipes, 1)
            model.leave()
            XCTAssertEqual(wipes, 1)
            XCTAssertEqual(model.saved, saves)
        }
    }

    func testAProviderSaveMovesEachStateOneWay() {
        typealias Machine = AidenProviderCreationMachine
        func machine(_ events: Machine.Event...) -> Machine {
            var machine = Machine()
            for event in events { _ = machine.handle(event) }
            return machine
        }
        let a = UUID(), b = UUID()
        let editing = machine()
        let saving = machine(.save(sameForm: false, freshKey: a))
        let retryable = machine(.save(sameForm: false, freshKey: a), .failed(a, "No"))
        let finished = machine(.leave)
        func run(_ start: Machine, _ event: Machine.Event) -> (Machine.State, [Machine.Effect]) {
            var machine = start
            let effects = machine.handle(event)
            return (machine.state, effects)
        }
        XCTAssertTrue(run(editing, .save(sameForm: true, freshKey: b)) == (.saving(b), [.send(b)]), "Nothing went out before")
        XCTAssertTrue(run(retryable, .save(sameForm: true, freshKey: b)) == (.saving(a), [.send(a)]))
        XCTAssertTrue(run(retryable, .save(sameForm: false, freshKey: b)) == (.saving(b), [.send(b)]))
        XCTAssertTrue(run(editing, .cannotSend("Off")) == (.editing(message: "Off"), []))
        XCTAssertTrue(run(retryable, .cannotSend("Off")) == (.retryable(key: a, message: "Off"), []))
        XCTAssertTrue(run(saving, .saved(a)) == (.finished(saved: true), [.forgetForm]))
        for start in [editing, saving, retryable] {
            XCTAssertTrue(run(start, .leave) == (.finished(saved: false), [.forgetForm]))
        }
        for start in [editing, saving, retryable, finished] {
            for event in [Machine.Event.saved(b), .failed(b, "No")] {
                XCTAssertTrue(run(start, event) == (start.state, []))
            }
        }
        XCTAssertTrue(run(finished, .leave) == (finished.state, []))
        XCTAssertEqual(AidenMachineTrace.take(from: Machine.self), [])
        for start in [saving, finished] {
            for event in [Machine.Event.save(sameForm: true, freshKey: b), .cannotSend("Off")] {
                XCTAssertTrue(run(start, event) == (start.state, []))
            }
        }
        XCTAssertEqual(AidenMachineTrace.take(from: Machine.self).map(\.state), ["saving", "saving", "finished", "finished"])
    }

    // MARK: Forgetting a computer

    func testForgettingMovesEachStateOneWay() {
        typealias Machine = AidenMachineForgetMachine
        func machine(_ events: Machine.Event...) -> Machine {
            var machine = Machine()
            for event in events { _ = machine.handle(event) }
            return machine
        }
        _ = AidenMachineTrace.take(from: Machine.self)
        let mac = Machine.Subject(id: "a", name: "Mac", message: "Gone")
        let other = Machine.Subject(id: "b", name: "Mini", message: "Gone")
        let idle = machine()
        let asking = machine(.ask(mac))
        let forgetting = machine(.ask(mac), .confirm)
        let failed = machine(.ask(mac), .confirm, .ended(failure: "No"))
        func run(_ start: Machine, _ event: Machine.Event) -> (Machine.State, [Machine.Effect]) {
            var machine = start
            let effects = machine.handle(event)
            return (machine.state, effects)
        }
        for start in [idle, asking, failed] { XCTAssertTrue(run(start, .ask(other)) == (.confirming(other), [])) }
        XCTAssertTrue(run(asking, .confirm) == (.forgetting(mac), [.forget("a")]))
        XCTAssertTrue(run(asking, .cancel) == (.idle, []))
        XCTAssertTrue(run(forgetting, .ended(failure: nil)) == (.idle, []))
        XCTAssertEqual(failed.state, .failed("No"))
        XCTAssertTrue(run(failed, .dismissFailure) == (.idle, []))
        for start in [idle, forgetting, failed] { XCTAssertTrue(run(start, .cancel) == (start.state, [])) }
        XCTAssertEqual(AidenMachineTrace.take(from: Machine.self), [])
        for start in [idle, forgetting, failed] { XCTAssertTrue(run(start, .confirm) == (start.state, []), "Only what was asked is forgotten") }
        XCTAssertTrue(run(forgetting, .ask(other)) == (forgetting.state, []))
        XCTAssertEqual(AidenMachineTrace.take(from: Machine.self).count, 4)
    }

    #if DEBUG
    func testForgettingAsksFirstAndTheQuestionKeepsItsWordsAsItLeaves() async throws {
        let preferences = AidenMachinePreferencesStore(defaults: AidenDemoHosts.isolatedDefaults())
        let coordinator = AidenDemoHosts.coordinator(.four, responder: AidenDemoResponder(), machinePreferences: preferences)
        let machines = AidenMachinesModel(coordinator: coordinator, preferences: preferences)
        machines.register()
        let forget = AidenMachineForgetModel(machines: machines)
        let laptop = try XCTUnwrap(machines.row("laptop"))

        forget.ask(laptop)
        XCTAssertTrue(forget.isAsking)
        forget.cancel()
        XCTAssertFalse(forget.isAsking)
        XCTAssertNotNil(machines.row("laptop"))
        let unasked = await forget.confirm(hapticScope: UUID(), fallback: "")
        XCTAssertFalse(unasked)
        XCTAssertNotNil(machines.row("laptop"), "Nothing is forgotten without the question")

        forget.ask(laptop)
        let gone = await forget.confirm(hapticScope: UUID(), fallback: "")
        XCTAssertTrue(gone)
        XCTAssertNil(machines.row("laptop"))
        XCTAssertFalse(forget.isAsking)
        XCTAssertEqual(forget.subject?.name, laptop.name)
        XCTAssertNil(forget.failure)
    }
    #endif

    // MARK: The memory switch

    func testTheMemorySwitchMovesEachStateOneWay() {
        typealias Machine = AidenMemorySwitchMachine
        func machine(_ events: Machine.Event...) -> Machine {
            var machine = Machine()
            for event in events { _ = machine.handle(event) }
            return machine
        }
        let on = AidenMemorySettings(enabled: true, revision: "r1"), off = AidenMemorySettings(enabled: false, revision: "r2")
        let closed = machine()
        let loading = machine(.open("a"), .load)
        let unavailable = machine(.open("a"), .notConnected("Off"))
        let retrying = machine(.open("a"), .notConnected("Off"), .load)
        let shown = machine(.open("a"), .load, .loaded(1, on))
        let rereading = machine(.open("a"), .load, .loaded(1, on), .load)
        let saving = machine(.open("a"), .load, .loaded(1, on), .flip(false))
        func run(_ start: Machine, _ event: Machine.Event) -> (Machine.State, [Machine.Effect]) {
            var machine = start
            let effects = machine.handle(event)
            return (machine.state, effects)
        }

        XCTAssertEqual(retrying.message, "Off", "The reason stays until the computer answers")
        XCTAssertEqual(saving.wanted, false)
        XCTAssertEqual(saving.settings, on)
        for start in [loading, unavailable, retrying, shown, rereading, saving] {
            XCTAssertTrue(run(start, .open("a")) == (start.state, []), "The same computer keeps what shows")
            XCTAssertEqual(run(start, .open("b")).0, .loading)
        }
        XCTAssertTrue(run(shown, .load) == (shown.state, [.read(2)]))
        XCTAssertTrue(run(saving, .load) == (saving.state, []))
        XCTAssertEqual(run(loading, .notConnected("Off")).0, .unavailable("Off"))
        XCTAssertEqual(run(shown, .notConnected("Off")).0, shown.state)
        XCTAssertEqual(run(loading, .loadFailed(1, "No")).0, .unavailable("No"))
        XCTAssertEqual(run(loading, .loadCancelled(1)).0, .loading)
        XCTAssertEqual(run(retrying, .loaded(1, on)).0, .shown(on, message: nil))
        XCTAssertEqual(run(rereading, .loaded(2, off)).0, .shown(off, message: nil))
        XCTAssertEqual(run(rereading, .loadFailed(2, "No")).0, shown.state)
        XCTAssertTrue(run(shown, .flip(false)) == (.saving(2, on, wanted: false), [.save(2, revision: "r1", enabled: false)]))
        XCTAssertEqual(run(shown, .cannotSave("Off")).0, .shown(on, message: "Off"))
        XCTAssertEqual(run(saving, .saved(2, off)).0, .shown(off, message: nil))
        XCTAssertEqual(run(saving, .refused(2, "No")).0, .shown(on, message: "No"))
        XCTAssertTrue(run(saving, .saveUnanswered(2)) == (saving.state, [.check(2)]))
        XCTAssertEqual(run(saving, .checked(2, nil)).0, .shown(on, message: nil))
        XCTAssertEqual(run(saving, .checked(2, off)).0, .shown(off, message: nil))

        // A read from before the flip, and answers under another token.
        var flipped = rereading
        _ = flipped.handle(.flip(false))
        XCTAssertEqual(run(flipped, .loaded(2, on)).0, flipped.state)
        for start in [closed, loading, unavailable, shown, rereading, saving] {
            for event in [
                Machine.Event.loaded(99, off), .loadFailed(99, "No"), .loadCancelled(99), .saved(99, off),
                .saveUnanswered(99), .checked(99, off), .refused(99, "No"),
            ] {
                XCTAssertTrue(run(start, event) == (start.state, []))
            }
        }
        XCTAssertEqual(AidenMachineTrace.take(from: Machine.self), [])

        let refused: [(Machine, Machine.Event)] = [
            (closed, .load), (closed, .flip(true)), (closed, .notConnected("Off")), (closed, .cannotSave("Off")),
            (loading, .flip(true)), (unavailable, .flip(true)), (shown, .flip(true)), (saving, .flip(true)),
            (loading, .cannotSave("Off")), (unavailable, .cannotSave("Off")), (saving, .cannotSave("Off")),
        ]
        for (start, event) in refused { XCTAssertTrue(run(start, event) == (start.state, [])) }
        XCTAssertEqual(AidenMachineTrace.take(from: Machine.self).count, refused.count)
    }
}
