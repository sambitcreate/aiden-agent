import XCTest
@testable import AidenOnTheGo

@MainActor
final class AidenPairingAttemptTests: XCTestCase {
    private let typedCode = "K7M2-9P4X-V8Q3-4R1N-T6B8"

    /// Stands in for the coordinator: each attempt waits for its answer.
    @MainActor
    private final class Pairer {
        private(set) var asked: [AidenPairingSubmission] = []
        private(set) var haptics: [AidenHapticEvent] = []
        private(set) var hapticKeys: Set<String> = []
        private(set) var stopped = 0
        private var waiting: [CheckedContinuation<AidenPairingAttemptResult, Never>] = []
        var reason: String?
        var paired = 0

        func makeModel() -> AidenPairingAttemptModel {
            let model = AidenPairingAttemptModel(
                pair: { [self] submission in
                    asked.append(submission)
                    let result = await withCheckedContinuation { waiting.append($0) }
                    if Task.isCancelled { stopped += 1 }
                    return result
                },
                takeReason: { [self] in
                    defer { reason = nil }
                    return reason
                },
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

    func testAScannedCodeThatPairsClosesThePageOnce() async {
        let pairer = Pairer()
        let model = pairer.makeModel()

        model.scanned("code")
        model.scanned("code")
        await settle("asked") { pairer.isAsked }
        XCTAssertTrue(model.isPairing)
        XCTAssertTrue(model.hasReadCode)
        pairer.answer(.succeeded)
        await settle("paired") { pairer.paired > 0 }

        XCTAssertEqual(pairer.asked, [.payload("code")])
        XCTAssertEqual(pairer.paired, 1)
        XCTAssertEqual(pairer.haptics, [.success])
        XCTAssertNil(model.failure)
    }

    func testAFailedScanSaysWhyAndPassesOverThatCodeOnly() async {
        let pairer = Pairer()
        let model = pairer.makeModel()

        model.scanned("used")
        await settle("asked") { pairer.isAsked }
        pairer.reason = "That code was already used."
        pairer.answer(.failed)
        await settle("failed") { model.failure != nil }

        XCTAssertEqual(model.failure, "That code was already used.")
        XCTAssertEqual(pairer.haptics, [.error])
        XCTAssertFalse(model.hasReadCode, "the camera is back")
        XCTAssertEqual(pairer.paired, 0)

        await settle("free") { !model.isPairing }
        model.scanned("used")
        XCTAssertFalse(model.isPairing)
        model.scanned("fresh")
        await settle("asked again") { pairer.isAsked }
        XCTAssertNil(model.failure)
        pairer.answer(.failed)
        await settle("failed again") { model.failure != nil }
        XCTAssertEqual(model.failure, AidenPairingAlertCopy.fallbackMessage)
        XCTAssertEqual(pairer.hapticKeys.count, 2, "each attempt's outcome is its own")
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
        XCTAssertFalse(model.isPairing)
        XCTAssertTrue(pairer.haptics.isEmpty)
    }

    func testATypedAttemptRunsAloneAndItsFailureGoesWithTheNextEdit() async throws {
        let pairer = Pairer()
        let model = pairer.makeModel()

        XCTAssertNil(model.submit(address: "mac.local", code: typedCode))
        XCTAssertNil(model.submit(address: "mac.local", code: typedCode))
        await settle("asked") { pairer.isAsked }
        XCTAssertEqual(pairer.asked, [
            .manual(endpoint: try XCTUnwrap(URL(string: "https://mac.local/api/aiden/v1")), code: typedCode)
        ])
        pairer.answer(.failed)
        await settle("failed") { model.failure != nil }
        XCTAssertNil(model.ignoredPayload)
        model.edited(address: false)
        XCTAssertNil(model.failure)
    }

    func testLeavingStopsTheAttemptQuietly() async {
        let pairer = Pairer()
        let model = pairer.makeModel()

        model.scanned("code")
        await settle("asked") { pairer.isAsked }
        model.leave()
        pairer.answer(.cancelled)
        await settle("stopped") { pairer.stopped == 1 }

        XCTAssertFalse(model.isPairing)
        XCTAssertFalse(model.hasReadCode)
        XCTAssertNil(model.failure)
        XCTAssertTrue(pairer.haptics.isEmpty)
        XCTAssertEqual(pairer.paired, 0)
    }

    /// Pins a bug: an attempt the page didn't stop can still come back
    /// cancelled, and then the camera never returns and nothing says why.
    func testPinsThatACancelledAttemptLeavesNoCameraAndNoReason() async {
        let pairer = Pairer()
        let model = pairer.makeModel()

        model.scanned("code")
        await settle("asked") { pairer.isAsked }
        pairer.reason = "Revoke the pending device."
        pairer.answer(.cancelled)
        await settle("over") { !model.isPairing }

        XCTAssertTrue(model.hasReadCode)
        XCTAssertNil(model.failure)
        XCTAssertNotNil(pairer.reason, "the reason is never read")
    }

    func testACodeReadDuringATypedAttemptIsNotTried() async {
        let pairer = Pairer()
        let model = pairer.makeModel()

        model.submit(address: "mac.local", code: typedCode)
        await settle("asked") { pairer.isAsked }
        model.scanned("code")
        pairer.answer(.failed)
        await settle("failed") { model.failure != nil }

        XCTAssertEqual(pairer.asked.count, 1)
        XCTAssertFalse(model.hasReadCode, "the camera is still there")
    }
}

// MARK: - The machine

final class AidenPairingAttemptMachineTests: XCTestCase {
    private typealias Machine = AidenPairingAttemptMachine
    private let typed = AidenPairingSubmission.manual(endpoint: URL(string: "https://mac.local/api/aiden/v1")!, code: "CODE")

    override func setUp() { _ = AidenMachineTrace.take(from: Machine.self) }

    private func machine(after events: [Machine.Event]) -> Machine {
        var machine = Machine()
        for event in events { _ = machine.handle(event) }
        return machine
    }

    private lazy var states: [(name: String, events: [Machine.Event])] = [
        ("entering", []),
        ("field error", [.submitted(.failure(.missingCode))]),
        ("scanning attempt", [.scanned("code")]),
        ("typed attempt", [.submitted(.success(typed))]),
        ("failed", [.scanned("code"), .finished(1, .failed("No"))]),
        ("succeeded", [.scanned("code"), .finished(1, .succeeded)]),
        ("ended scan", [.scanned("code"), .finished(1, .cancelled)]),
        ("ended typing", [.submitted(.success(typed)), .finished(1, .cancelled)]),
    ]

    /// What each event leads to from each state, in the order of `states`.
    /// Nil leaves the state alone; a star marks an event that is refused.
    func testEveryEventInEveryState() {
        let table: [(event: Machine.Event, leadsTo: [Machine.State?], refusedIn: Set<Int>)] = [
            (.scanned("other"),
             [.attempting(1, .payload("other"), isScan: true), .attempting(1, .payload("other"), isScan: true), nil, nil,
              .attempting(2, .payload("other"), isScan: true), nil, nil, .attempting(2, .payload("other"), isScan: true)],
             [2, 3, 5, 6]),
            (.submitted(.success(typed)),
             [.attempting(1, typed, isScan: false), .attempting(1, typed, isScan: false), nil, nil,
              .attempting(2, typed, isScan: false), nil,
              .attempting(2, typed, isScan: false), .attempting(2, typed, isScan: false)],
             [2, 3, 5]),
            (.submitted(.failure(.insecureAddress)),
             [.entering(.insecureAddress), .entering(.insecureAddress), nil, nil, .entering(.insecureAddress), nil,
              .entering(.insecureAddress), .entering(.insecureAddress)],
             [2, 3, 5]),
            (.edited(address: false), [nil, .entering(nil), nil, nil, .entering(nil), nil, nil, nil], []),
            (.edited(address: true), [nil, nil, nil, nil, .entering(nil), nil, nil, nil], []),
            (.finished(1, .succeeded), [nil, nil, .succeeded, .succeeded, nil, nil, nil, nil], []),
            (.finished(1, .failed("Late")), [nil, nil, .failed("Late"), .failed("Late"), nil, nil, nil, nil], []),
            (.left, [nil] + Array(repeating: .entering(nil), count: 7), []),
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
        XCTAssertEqual(machine.state, .attempting(2, .payload("code"), isScan: true))
        XCTAssertEqual(machine.handle(.finished(1, .succeeded)), [])
        XCTAssertEqual(machine.state, .attempting(2, .payload("code"), isScan: true))
        XCTAssertEqual(machine.handle(.finished(2, .succeeded)), [.haptic(.success, 2), .paired])
    }

    func testOnlyAFailedScanIsPassedOver() {
        XCTAssertEqual(machine(after: [.scanned("code"), .finished(1, .failed("No"))]).ignoredPayload, "code")
        XCTAssertNil(machine(after: [.submitted(.success(.payload("code"))), .finished(1, .failed("No"))]).ignoredPayload)
        XCTAssertNil(machine(after: [.scanned("code"), .finished(1, .failed("No")), .left]).ignoredPayload)
    }
}
