import XCTest
@testable import AidenOnTheGo

/// A computer's keep-awake route. Writes can fail with a given error or be
/// held until released; reads can fail or be held the same way.
private actor FakeKeepAwakeComputer: AidenKeepAwakeTransport {
    private(set) var stored: AidenKeepAwakeStatus
    private(set) var writes: [(revision: String, enabled: Bool)] = []
    private(set) var reads = 0
    private var writeFailure: Error?
    private var readFailure: Error?
    /// Saves the write, then the connection drops: the answer never arrives.
    private var dropsAnswers = false
    private var holdsWrites = false
    private var holdsReads = false
    private var held: [CheckedContinuation<Void, Never>] = []

    init(supported: Bool = true, enabled: Bool, revision: String = "r1") {
        stored = AidenKeepAwakeStatus(revision: revision, supported: supported, enabled: enabled, active: enabled)
    }

    func configure(
        writeFailure: Error? = nil,
        readFailure: Error? = nil,
        dropsAnswers: Bool = false,
        holds: Bool = false,
        holdsReads: Bool = false
    ) {
        self.writeFailure = writeFailure
        self.readFailure = readFailure
        self.dropsAnswers = dropsAnswers
        holdsWrites = holds
        self.holdsReads = holdsReads
    }

    /// Someone changed it on the computer itself.
    func changeOnComputer(enabled: Bool) {
        stored = AidenKeepAwakeStatus(revision: "\(stored.revision)-local", supported: true, enabled: enabled, active: enabled)
    }

    var heldCount: Int { held.count }

    func release() {
        holdsWrites = false
        holdsReads = false
        let waiting = held
        held = []
        waiting.forEach { $0.resume() }
    }

    func keepAwake() async throws -> AidenKeepAwakeStatus {
        reads += 1
        if holdsReads {
            await withCheckedContinuation { held.append($0) }
        }
        if let readFailure { throw readFailure }
        return stored
    }

    func updateKeepAwake(revision: String, enabled: Bool) async throws -> AidenKeepAwakeStatus {
        writes.append((revision, enabled))
        if holdsWrites {
            await withCheckedContinuation { held.append($0) }
        }
        try Task.checkCancellation()
        if let writeFailure { throw writeFailure }
        stored = AidenKeepAwakeStatus(revision: "r\(writes.count + 1)", supported: true, enabled: enabled, active: enabled)
        if dropsAnswers { throw URLError(.networkConnectionLost) }
        return stored
    }
}

@MainActor
final class AidenKeepAwakeModelTests: XCTestCase {
    private func loaded(_ computer: FakeKeepAwakeComputer, id: String = "mac-a") async -> AidenKeepAwakeModel {
        let model = AidenKeepAwakeModel()
        await model.load(computerId: id, transport: computer)
        return model
    }

    private func waitForHeldCall(on computer: FakeKeepAwakeComputer) async {
        for _ in 0..<200 where await computer.heldCount == 0 {
            await Task.yield()
        }
    }

    private static func serverError(_ status: Int, code: String) throws -> AidenRemoteClientError {
        let json = #"{"code":"\#(code)","message":"refused","requestId":"req_test_1","retryable":false}"#
        return .server(
            statusCode: status,
            body: try AidenRemoteJSONDecoder.decode(AidenRemoteErrorEnvelope.Body.self, from: Data(json.utf8))
        )
    }

    func testAFlipShowsAtOnceAndKeepsTheComputersAnswer() async {
        let computer = FakeKeepAwakeComputer(enabled: false)
        let model = await loaded(computer)
        XCTAssertEqual(model.isOn, false)
        XCTAssertTrue(model.showsRow)
        XCTAssertFalse(model.isHoldingAwake)

        let save = model.setEnabled(true, transport: computer)
        XCTAssertEqual(model.isOn, true, "The switch moves before the computer answers")
        XCTAssertTrue(model.isSaving)
        await save?.value

        XCTAssertEqual(model.status?.revision, "r2")
        XCTAssertEqual(model.isOn, true)
        XCTAssertTrue(model.isHoldingAwake, "The computer says it is holding itself awake")
        XCTAssertNil(model.errorMessage)
        let writes = await computer.writes
        XCTAssertEqual(writes.map(\.revision), ["r1"], "The write carries the revision it was made over")
    }

    func testAFailedSavePutsTheSwitchBackAndSaysSo() async {
        let computer = FakeKeepAwakeComputer(enabled: true)
        let model = await loaded(computer)
        await computer.configure(writeFailure: URLError(.timedOut))

        await model.setEnabled(false, transport: computer)?.value

        XCTAssertEqual(model.isOn, true, "The computer still holds the old value")
        XCTAssertEqual(model.errorMessage, AidenKeepAwakeModel.couldNotSave)
        XCTAssertTrue(model.showsRow)
    }

    /// The computer read the write and said no.
    func testARefusedSavePutsTheSwitchBackWithoutAskingAgain() async throws {
        let computer = FakeKeepAwakeComputer(enabled: true)
        let model = await loaded(computer)
        await computer.configure(writeFailure: try Self.serverError(500, code: "internal_error"))

        await model.setEnabled(false, transport: computer)?.value

        XCTAssertEqual(model.isOn, true)
        XCTAssertEqual(model.errorMessage, AidenKeepAwakeModel.couldNotSave)
        let reads = await computer.reads
        XCTAssertEqual(reads, 1, "A refusal is an answer: nothing to ask again")
    }

    /// A conflict whose follow-up read fails can't claim the switch shows the
    /// computer's setting.
    func testAConflictThatCantBeReadSaysToLookAgain() async throws {
        let computer = FakeKeepAwakeComputer(enabled: false)
        let model = await loaded(computer)
        await computer.configure(
            writeFailure: try Self.serverError(409, code: "revision_conflict"),
            readFailure: URLError(.notConnectedToInternet)
        )

        await model.setEnabled(true, transport: computer)?.value

        XCTAssertEqual(model.isOn, false)
        XCTAssertEqual(model.errorMessage, AidenKeepAwakeModel.changedElsewhereUnread)
        XCTAssertTrue(model.showsRow)
    }

    /// A stale revision: the switch shows what the computer holds now, not
    /// the phone's guess, and says it changed there.
    func testAChangeOnTheComputerWinsOverTheFlip() async throws {
        let computer = FakeKeepAwakeComputer(enabled: false)
        let model = await loaded(computer)
        await computer.changeOnComputer(enabled: true)
        await computer.configure(writeFailure: try Self.serverError(409, code: "revision_conflict"))

        // The phone still thinks it is off and asks to turn it on…
        await model.setEnabled(true, transport: computer)?.value
        XCTAssertEqual(model.isOn, true)
        XCTAssertEqual(model.status?.revision, "r1-local", "It shows the computer's own setting")
        XCTAssertEqual(model.errorMessage, AidenKeepAwakeModel.changedElsewhere)

        // …and the next flip is made over the computer's revision.
        await computer.configure()
        await model.setEnabled(false, transport: computer)?.value
        let writes = await computer.writes
        XCTAssertEqual(writes.last?.revision, "r1-local")
        XCTAssertEqual(model.isOn, false)
    }

    /// The answer was lost on the network after the computer saved it, so the
    /// phone asks the computer what it saved instead of putting it back.
    func testALostAnswerShowsWhatTheComputerSaved() async {
        let computer = FakeKeepAwakeComputer(enabled: false)
        let model = await loaded(computer)
        await computer.configure(dropsAnswers: true)

        await model.setEnabled(true, transport: computer)?.value

        XCTAssertEqual(model.isOn, true)
        XCTAssertEqual(model.status?.revision, "r2")
        XCTAssertNil(model.errorMessage, "Nothing went wrong that the person needs to hear about")
        let reads = await computer.reads
        XCTAssertEqual(reads, 2)
    }

    /// `aiden serve` has no keep-awake route: the row leaves rather than
    /// offer a switch that can't work.
    func testAComputerWithoutTheRouteShowsNoRow() async throws {
        let computer = FakeKeepAwakeComputer(enabled: false)
        await computer.configure(readFailure: try Self.serverError(404, code: "not_found"))
        let model = await loaded(computer)

        XCTAssertFalse(model.showsRow)
        XCTAssertNil(model.isOn)
        XCTAssertNil(model.setEnabled(true, transport: computer), "Nothing is sent without a value")
    }

    func testARouteThatDisappearsMidSaveHidesTheRow() async throws {
        let computer = FakeKeepAwakeComputer(enabled: false)
        let model = await loaded(computer)
        await computer.configure(writeFailure: try Self.serverError(404, code: "not_found"))

        await model.setEnabled(true, transport: computer)?.value

        XCTAssertFalse(model.showsRow)
        XCTAssertNil(model.errorMessage)
    }

    func testAComputerThatCantStayAwakeShowsNoRow() async {
        let computer = FakeKeepAwakeComputer(supported: false, enabled: false)
        let model = await loaded(computer)

        XCTAssertFalse(model.showsRow)
        XCTAssertNil(model.setEnabled(true, transport: computer))
        let writes = await computer.writes
        XCTAssertTrue(writes.isEmpty)
    }

    func testAnOfflineComputerShowsNoRowUntilItCanBeAsked() async {
        let model = AidenKeepAwakeModel()
        await model.load(computerId: "mac-a", transport: nil)
        XCTAssertFalse(model.showsRow)

        let computer = FakeKeepAwakeComputer(enabled: true)
        await model.load(computerId: "mac-a", transport: computer)
        XCTAssertTrue(model.showsRow)
        XCTAssertEqual(model.isOn, true)
    }

    /// While the first read runs the row shows a loading switch; nothing
    /// can be flipped until the computer answers.
    func testTheFirstReadShowsALoadingSwitch() async {
        let computer = FakeKeepAwakeComputer(enabled: true)
        await computer.configure(holdsReads: true)
        let model = AidenKeepAwakeModel()
        let load = Task { await model.load(computerId: "mac-a", transport: computer) }
        await waitForHeldCall(on: computer)

        XCTAssertTrue(model.showsRow)
        XCTAssertNil(model.isOn)
        XCTAssertNil(model.setEnabled(false, transport: computer))

        await computer.release()
        await load.value
        XCTAssertEqual(model.isOn, true)
    }

    func testAnAnswerForTheLastComputerIsDropped() async {
        let slow = FakeKeepAwakeComputer(enabled: true)
        await slow.configure(holdsReads: true)
        let model = AidenKeepAwakeModel()
        let first = Task { await model.load(computerId: "mac-a", transport: slow) }
        await waitForHeldCall(on: slow)

        let other = FakeKeepAwakeComputer(enabled: false, revision: "b1")
        await model.load(computerId: "mac-b", transport: other)
        await slow.release()
        await first.value

        XCTAssertEqual(model.status?.revision, "b1")
        XCTAssertEqual(model.isOn, false)
    }

    func testASecondFlipWhileSavingSendsNothing() async {
        let computer = FakeKeepAwakeComputer(enabled: false)
        let model = await loaded(computer)
        await computer.configure(holds: true)

        let save = model.setEnabled(true, transport: computer)
        await waitForHeldCall(on: computer)
        XCTAssertNil(model.setEnabled(false, transport: computer))
        await computer.release()
        await save?.value

        let writes = await computer.writes
        XCTAssertEqual(writes.count, 1)
        XCTAssertEqual(model.isOn, true)
    }

    /// Going Back cancels the page's tasks, not the save the switch showed.
    func testLeavingThePageDoesNotCancelTheSave() async {
        let computer = FakeKeepAwakeComputer(enabled: false)
        let model = await loaded(computer)
        await computer.configure(holds: true)

        let page = Task { @MainActor in
            await model.setEnabled(true, transport: computer)?.value
        }
        await waitForHeldCall(on: computer)
        page.cancel()
        await computer.release()
        await page.value

        XCTAssertEqual(model.isOn, true)
        let stored = await computer.stored
        XCTAssertTrue(stored.enabled)
    }

    func testAFlipWithoutAConnectionSaysToConnect() async {
        let computer = FakeKeepAwakeComputer(enabled: false)
        let model = await loaded(computer)

        XCTAssertNil(model.setEnabled(true, transport: nil))
        XCTAssertEqual(model.isOn, false)
        XCTAssertEqual(model.errorMessage, AidenKeepAwakeModel.notConnected)
    }
}
