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
