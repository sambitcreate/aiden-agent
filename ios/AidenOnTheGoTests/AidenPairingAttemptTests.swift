import XCTest
@testable import AidenOnTheGo

@MainActor
final class AidenPairingAttemptTests: XCTestCase {
    private typealias State = AidenPairingAttemptMachine.State
    private let typedCode = "K7M2-9P4X-V8Q3-4R1N-T6B8"

    /// Stands in for the coordinator: each attempt waits for its answer.
    @MainActor
    private final class Pairer {
        private(set) var asked: [AidenPairingSubmission] = []
        private(set) var haptics: [AidenHapticEvent] = []
        private(set) var hapticKeys: Set<String> = []
        private var waiting: [CheckedContinuation<AidenPairingAttemptResult, Never>] = []
        var reason: String?
        var paired = 0

        func makeModel(pace: AidenPairingAttemptModel.Pace = .init(reading: .zero, connected: .zero)) -> AidenPairingAttemptModel {
            let model = AidenPairingAttemptModel(
                pace: pace,
                pair: { [self] submission in
                    asked.append(submission)
                    return await withCheckedContinuation { waiting.append($0) }
                },
                takeReason: { [self] in
                    defer { reason = nil }
                    return reason
                },
                returnReason: { [self] in reason = $0 },
                playHaptic: { [self] event, key in
                    haptics.append(event)
                    hapticKeys.insert(key)
                }
            )
            model.onPaired = { [self] in paired += 1 }
            return model
        }

        var isAsked: Bool { !waiting.isEmpty }
        func answer(_ result: AidenPairingAttemptResult) { waiting.removeFirst().resume(returning: result) }
    }

    private func settle(_ what: String, file: StaticString = #filePath, line: UInt = #line, until done: () -> Bool) async {
        for _ in 0..<2_000 where !done() { await Task.yield() }
        XCTAssertTrue(done(), what, file: file, line: line)
    }

    private func scanFailure(_ model: AidenPairingAttemptModel) -> String? {
        if case .failed(let reason, let attempt) = model.state, attempt.isScan { return reason }
        return nil
    }

    func testAScannedCodeThatPairsClosesThePageOnce() async {
        let pairer = Pairer()
        let model = pairer.makeModel()

        model.scanned("code")
        XCTAssertEqual(pairer.haptics, [.firm], "felt as the code is read")
        XCTAssertTrue(model.isBusy)
        await settle("asked") { pairer.isAsked }
        pairer.answer(.succeeded)
        await settle("paired") { pairer.paired > 0 }

        XCTAssertEqual(pairer.asked, [.payload("code")])
        XCTAssertEqual(pairer.paired, 1)
        XCTAssertEqual(pairer.haptics, [.firm, .success])
        XCTAssertEqual(pairer.hapticKeys.count, 2, "neither hides the other")
    }

    func testAFailedScanSaysWhyAndCanBeTriedAgain() async {
        let pairer = Pairer()
        let model = pairer.makeModel()

        model.scanned("code")
        await settle("asked") { pairer.isAsked }
        pairer.reason = "It isn't answering."
        pairer.answer(.failed)
        await settle("failed") { scanFailure(model) != nil }
        XCTAssertEqual(scanFailure(model), "It isn't answering.")
        XCTAssertEqual(pairer.haptics, [.firm, .error])
        XCTAssertNil(model.typedFailure, "the fields had no part in it")
        XCTAssertEqual(pairer.paired, 0)

        model.retry()
        await settle("asked again") { pairer.isAsked }
        XCTAssertEqual(pairer.asked, [.payload("code"), .payload("code")])
        XCTAssertEqual(pairer.haptics, [.firm, .error], "a tap already has its own feel")
        pairer.answer(.failed)
        await settle("failed again") { scanFailure(model) != nil }
        XCTAssertEqual(scanFailure(model), AidenPairingAlertCopy.fallbackMessage)
        XCTAssertEqual(pairer.haptics, [.firm, .error, .error])
        XCTAssertEqual(pairer.hapticKeys.count, 3)
    }

    /// An answer that comes at once would otherwise cut the frame off on its
    /// way to the code.
    func testWhatWasReadStaysUpForAMomentBeforeItsAnswerShows() async throws {
        let pairer = Pairer()
        let model = pairer.makeModel(pace: .init(reading: .milliseconds(150), connected: .milliseconds(150)))
        let clock = ContinuousClock()

        let start = clock.now
        model.scanned("code")
        await settle("asked") { pairer.isAsked }
        pairer.answer(.succeeded)
        while !pairer.haptics.contains(.success), clock.now - start < .seconds(5) { try await Task.sleep(for: .milliseconds(5)) }
        XCTAssertGreaterThanOrEqual(clock.now - start, .milliseconds(150))
        XCTAssertEqual(pairer.paired, 0, "Connected is still up")
        while pairer.paired == 0, clock.now - start < .seconds(5) { try await Task.sleep(for: .milliseconds(5)) }
        XCTAssertEqual(pairer.paired, 1)
        XCTAssertGreaterThanOrEqual(clock.now - start, .milliseconds(300))
    }

    /// The shell shows a reason it finds as an alert, over whatever page is up.
    /// So none waits there while the frame is still closing onto the code, but
    /// one for a page that closed meanwhile goes back.
    func testAReasonIsTheShellsOnlyOnceThePageHasGone() async {
        for leaves in [false, true] {
            let pairer = Pairer()
            let model = pairer.makeModel(pace: .init(reading: .milliseconds(200), connected: .zero))
            model.scanned("code")
            await settle("asked") { pairer.isAsked }
            pairer.reason = "Revoke the pending device."
            pairer.answer(.failed)
            await settle("taken at once") { pairer.reason == nil }
            XCTAssertNil(scanFailure(model), "what was read is still up")
            if leaves {
                model.leave()
                await settle("given back") { pairer.reason == "Revoke the pending device." }
                XCTAssertEqual(pairer.haptics, [.firm])
            } else {
                let clock = ContinuousClock()
                let start = clock.now
                while scanFailure(model) == nil, clock.now - start < .seconds(5) { try? await Task.sleep(for: .milliseconds(5)) }
                XCTAssertEqual(scanFailure(model), "Revoke the pending device.")
                XCTAssertNil(pairer.reason)
            }
        }
    }

    func testTheCameraReadsNothingUntilACancelledScanIsOver() async {
        let pairer = Pairer()
        let model = pairer.makeModel()
        model.scanned("code")
        await settle("asked") { pairer.isAsked }
        model.stop()
        XCTAssertTrue(model.isConnectingScan)
        pairer.answer(.cancelled)
        await settle("over") { !model.isConnectingScan }
        XCTAssertNil(model.submit(address: "mac.local", code: typedCode))
        XCTAssertFalse(model.isConnectingScan)
    }

    func testLeavingWhileConnectedStandsDoesNotCloseThePageTwice() async throws {
        let pairer = Pairer()
        let model = pairer.makeModel(pace: .init(reading: .zero, connected: .milliseconds(50)))
        model.scanned("code")
        await settle("asked") { pairer.isAsked }
        pairer.answer(.succeeded)
        await settle("connected") { pairer.haptics.contains(.success) }
        model.leave()
        try await Task.sleep(for: .milliseconds(120))
        XCTAssertEqual(pairer.paired, 0)
    }

    func testTypedInputThatCannotBeSentNamesItsFieldUntilThatFieldIsEdited() {
        let pairer = Pairer()
        let model = pairer.makeModel()

        XCTAssertEqual(model.submit(address: "http://mac.local", code: typedCode), .insecureAddress)
        model.edited(address: false)
        XCTAssertEqual(model.inputError, .insecureAddress)
        model.edited(address: true)
        XCTAssertNil(model.inputError)
        XCTAssertEqual(model.submit(address: "mac.local", code: "SHORT"), .invalidCode)
        XCTAssertFalse(model.isBusy)
        XCTAssertTrue(pairer.haptics.isEmpty)
    }

    func testATypedAttemptRunsAloneAndItsFailureGoesWithTheNextEdit() async throws {
        let pairer = Pairer()
        let model = pairer.makeModel()

        XCTAssertNil(model.submit(address: "mac.local", code: typedCode))
        XCTAssertNil(model.submit(address: "mac.local", code: typedCode))
        XCTAssertTrue(model.isConnectingTyped)
        await settle("asked") { pairer.isAsked }
        XCTAssertEqual(pairer.asked, [
            .manual(endpoint: try XCTUnwrap(URL(string: "https://mac.local/api/aiden/v1")), code: typedCode)
        ])
        pairer.answer(.failed)
        await settle("failed") { model.typedFailure != nil }
        XCTAssertEqual(pairer.haptics, [.error])
        model.edited(address: false)
        XCTAssertNil(model.typedFailure)
    }

    func testStoppingWaitsForTheComputersLastWord() async {
        for (answer, reason, expected) in [
            (AidenPairingAttemptResult.cancelled, nil, State.entering(nil)),
            (.succeeded, nil, .succeeded(.init(id: 1, submission: .payload("code"), isScan: true))),
            (.cancelled, "Revoke the pending device.", .failed("Revoke the pending device.", .init(id: 1, submission: .payload("code"), isScan: true))),
        ] as [(AidenPairingAttemptResult, String?, State)] {
            let pairer = Pairer()
            let model = pairer.makeModel()
            model.scanned("code")
            await settle("asked") { pairer.isAsked }
            model.stop()
            XCTAssertTrue(model.isBusy, "the last one is still on its way out")
            model.scanned("another")
            pairer.reason = reason
            pairer.answer(answer)
            await settle("over") { model.state == expected }
            XCTAssertEqual(pairer.asked.count, 1)
        }
    }

    func testLeavingStopsTheAttemptQuietly() async {
        let pairer = Pairer()
        let model = pairer.makeModel()

        model.scanned("code")
        await settle("asked") { pairer.isAsked }
        model.leave()
        XCTAssertEqual(model.state, .entering(nil))
        pairer.reason = "Revoke the pending device."
        pairer.answer(.cancelled)
        for _ in 0..<50 { await Task.yield() }

        XCTAssertEqual(model.state, .entering(nil))
        XCTAssertNotNil(pairer.reason, "left for the shell to show")
        XCTAssertEqual(pairer.haptics, [.firm])
        XCTAssertEqual(pairer.paired, 0)
    }
}

// MARK: - The machine

final class AidenPairingAttemptMachineTests: XCTestCase {
    private typealias Machine = AidenPairingAttemptMachine
    private typealias Attempt = Machine.Attempt
    private let typed = AidenPairingSubmission.manual(endpoint: URL(string: "https://mac.local/api/aiden/v1")!, code: "CODE")

    private func scan(_ id: Int, _ code: String = "code") -> Attempt { .init(id: id, submission: .payload(code), isScan: true) }
    private func entry(_ id: Int) -> Attempt { .init(id: id, submission: typed, isScan: false) }

    private func machine(after events: [Machine.Event]) -> Machine {
        var machine = Machine()
        for event in events { _ = machine.handle(event) }
        return machine
    }

    /// What each event leads to from each state, in the order of `states`.
    /// Nil leaves the state alone; `refusedIn` are the states that turn it down.
    func testEveryEventInEveryState() {
        let states: [(name: String, events: [Machine.Event])] = [
            ("entering", []),
            ("field error", [.submitted(.failure(.missingCode))]),
            ("scanning attempt", [.scanned("code")]),
            ("typed attempt", [.submitted(.success(typed))]),
            ("stopping", [.scanned("code"), .stopped]),
            ("failed", [.scanned("code"), .finished(1, .failed("No"))]),
            ("succeeded", [.scanned("code"), .finished(1, .succeeded)]),
        ]
        let table: [(event: Machine.Event, leadsTo: [Machine.State?], refusedIn: Set<Int>)] = [
            (.scanned("other"),
             [.attempting(scan(1, "other")), .attempting(scan(1, "other")), nil, nil, nil, .attempting(scan(2, "other")), nil],
             [2, 3, 4, 6]),
            (.submitted(.success(typed)),
             [.attempting(entry(1)), .attempting(entry(1)), nil, nil, nil, .attempting(entry(2)), nil],
             [2, 3, 4, 6]),
            (.submitted(.failure(.insecureAddress)),
             [.entering(.insecureAddress), .entering(.insecureAddress), nil, nil, nil, .entering(.insecureAddress), nil],
             [2, 3, 4, 6]),
            (.retried, [nil, nil, nil, nil, nil, .attempting(scan(2)), nil], [0, 1, 2, 3, 4, 6]),
            (.edited(address: false), [nil, .entering(nil), nil, nil, nil, .entering(nil), nil], []),
            (.edited(address: true), [nil, nil, nil, nil, nil, .entering(nil), nil], []),
            (.stopped, [nil, nil, .stopping(scan(1)), .stopping(entry(1)), nil, nil, nil], [0, 1, 4, 5, 6]),
            (.finished(1, .succeeded),
             [nil, nil, .succeeded(scan(1)), .succeeded(entry(1)), .succeeded(scan(1)), nil, nil], []),
            (.finished(1, .cancelled), [nil, nil, .entering(nil), .entering(nil), .entering(nil), nil, nil], []),
            (.finished(1, .failed("Late")),
             [nil, nil, .failed("Late", scan(1)), .failed("Late", entry(1)), .failed("Late", scan(1)), nil, nil], []),
            (.left, Array(repeating: .entering(nil), count: 7), []),
        ]
        for row in table {
            for (index, state) in states.enumerated() {
                var machine = machine(after: state.events)
                let before = machine.state
                _ = AidenMachineTrace.take(from: Machine.self)
                _ = machine.handle(row.event)
                XCTAssertEqual(machine.state, row.leadsTo[index] ?? before, "\(row.event) in \(state.name)")
                XCTAssertEqual(
                    AidenMachineTrace.take(from: Machine.self).count,
                    row.refusedIn.contains(index) ? 1 : 0,
                    "\(row.event) in \(state.name)"
                )
            }
        }
    }

    func testAnAnswerToAnAttemptThatWasLetGoChangesNothing() {
        var machine = machine(after: [.scanned("code"), .left, .scanned("code")])
        XCTAssertEqual(machine.state, .attempting(scan(2)))
        XCTAssertEqual(machine.handle(.finished(1, .succeeded)), [])
        XCTAssertEqual(machine.state, .attempting(scan(2)))
        XCTAssertEqual(machine.handle(.finished(2, .succeeded)), [.haptic(.success, 2), .paired(scan(2))])
    }

    func testOnlyACodeTheCameraReadIsFelt() {
        var machine = Machine()
        XCTAssertEqual(machine.handle(.scanned("code")), [.start(scan(1)), .haptic(.firm, 1)])
        _ = machine.handle(.finished(1, .failed("No")))
        XCTAssertEqual(machine.handle(.retried), [.start(scan(2))])
        _ = machine.handle(.left)
        XCTAssertEqual(machine.handle(.submitted(.success(typed))), [.start(entry(3))])
    }
}
