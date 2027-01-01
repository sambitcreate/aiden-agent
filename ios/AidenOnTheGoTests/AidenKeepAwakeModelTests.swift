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
    /// A held read answers with what the computer held when it was asked.
    private var readsAhead = false
    private var held: [CheckedContinuation<Void, Never>] = []

    init(supported: Bool = true, enabled: Bool, revision: String = "r1") {
        stored = AidenKeepAwakeStatus(revision: revision, supported: supported, enabled: enabled, active: enabled)
    }

    func configure(
        writeFailure: Error? = nil,
        readFailure: Error? = nil,
        dropsAnswers: Bool = false,
        holds: Bool = false,
        holdsReads: Bool = false,
        readsAhead: Bool = false
    ) {
        self.writeFailure = writeFailure
        self.readFailure = readFailure
        self.dropsAnswers = dropsAnswers
        holdsWrites = holds
        self.holdsReads = holdsReads
        self.readsAhead = readsAhead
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

    func releaseFirst() { held.removeFirst().resume() }

    func keepAwake() async throws -> AidenKeepAwakeStatus {
        reads += 1
        let asked = stored
        if holdsReads {
            await withCheckedContinuation { held.append($0) }
        }
        if let readFailure { throw readFailure }
        return readsAhead ? asked : stored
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

    private func waitForHeldCall(on computer: FakeKeepAwakeComputer, count: Int = 1) async {
        for _ in 0..<200 where await computer.heldCount < count {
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

    func testAFirstReadThatIsStoppedLeavesTheRowOutUntilTheNext() async {
        let computer = FakeKeepAwakeComputer(enabled: true)
        await computer.configure(readFailure: CancellationError())
        let model = await loaded(computer)

        XCTAssertFalse(model.showsRow)
        XCTAssertFalse(model.isLoading)
        XCTAssertFalse(model.isUnavailable, "It was never told the computer has none")

        await computer.configure()
        await model.load(computerId: "mac-a", transport: computer)
        XCTAssertEqual(model.isOn, true)
        XCTAssertTrue(model.showsRow)
    }

    func testARetryAfterAFailedFirstReadStaysHiddenUntilItAnswers() async {
        let computer = FakeKeepAwakeComputer(enabled: true)
        await computer.configure(readFailure: URLError(.timedOut))
        let model = await loaded(computer)
        XCTAssertFalse(model.showsRow)

        await computer.configure(holdsReads: true)
        let retry = Task { await model.load(computerId: "mac-a", transport: computer) }
        await waitForHeldCall(on: computer)
        XCTAssertFalse(model.showsRow)

        await computer.release()
        await retry.value
        XCTAssertTrue(model.showsRow)
        XCTAssertEqual(model.isOn, true)
    }

    func testAReadFromBeforeASaveIsDropped() async {
        let computer = FakeKeepAwakeComputer(enabled: false)
        let model = await loaded(computer)
        await computer.configure(holdsReads: true)
        let read = Task { await model.load(computerId: "mac-a", transport: computer) }
        await waitForHeldCall(on: computer)

        await model.setEnabled(true, transport: computer)?.value
        await computer.changeOnComputer(enabled: false)
        await computer.release()
        await read.value

        XCTAssertEqual(model.status?.revision, "r2")
        XCTAssertEqual(model.isOn, true)
    }

    func testAComputerThatDropsKeepsTheSwitchItLastShowed() async {
        let computer = FakeKeepAwakeComputer(enabled: true)
        let model = await loaded(computer)

        await model.load(computerId: "mac-a", transport: nil)
        XCTAssertTrue(model.showsRow)
        XCTAssertEqual(model.isOn, true)

        await computer.configure(readFailure: URLError(.timedOut))
        await model.load(computerId: "mac-a", transport: computer)
        XCTAssertTrue(model.showsRow)
        XCTAssertEqual(model.isOn, true)
    }

    /// The save goes on over its own computer while the page shows another.
    func testASaveLeftBehindOnTheLastComputerSaysNothingOfThisOne() async {
        let first = FakeKeepAwakeComputer(enabled: false)
        let model = await loaded(first)
        await first.configure(holds: true)
        let save = model.setEnabled(true, transport: first)
        await waitForHeldCall(on: first)

        let other = FakeKeepAwakeComputer(enabled: false, revision: "b1")
        await model.load(computerId: "mac-b", transport: other)
        XCTAssertFalse(model.isSaving)
        await model.setEnabled(true, transport: other)?.value
        await first.release()
        await save?.value

        XCTAssertEqual(model.isOn, true)
        XCTAssertNil(model.errorMessage)
        let stored = await first.stored
        XCTAssertTrue(stored.enabled, "Another computer's page never stops the save")
    }

    /// The note goes with the setting it was about: once the computer is back
    /// and read, it no longer asks the person to connect to it.
    func testAGoodReadEndsTheNoteFromBefore() async {
        let computer = FakeKeepAwakeComputer(enabled: false)
        let model = await loaded(computer)
        XCTAssertNil(model.setEnabled(true, transport: nil))
        XCTAssertEqual(model.errorMessage, AidenKeepAwakeModel.notConnected)

        await computer.configure(readFailure: URLError(.timedOut))
        await model.load(computerId: "mac-a", transport: computer)
        XCTAssertEqual(model.errorMessage, AidenKeepAwakeModel.notConnected, "A read that failed says nothing new")

        await computer.configure()
        await model.load(computerId: "mac-a", transport: computer)
        XCTAssertNil(model.errorMessage)
    }

    /// A read that overlaps a save is older than the save's answer, whichever
    /// way the read ends.
    func testAMissingRouteReadDuringASaveNeverHidesWhatItSaved() async throws {
        let computer = FakeKeepAwakeComputer(enabled: false)
        let model = await loaded(computer)
        await computer.configure(readFailure: try Self.serverError(404, code: "not_found"), holds: true)
        let save = model.setEnabled(true, transport: computer)
        await waitForHeldCall(on: computer)

        await model.load(computerId: "mac-a", transport: computer)
        XCTAssertTrue(model.showsRow)
        await computer.release()
        await save?.value

        XCTAssertEqual(model.isOn, true)
        XCTAssertTrue(model.showsRow)
    }

    /// A read asked for while a save is out may have been answered before it.
    func testAReadBegunDuringASaveNeverPutsTheOldSettingBack() async {
        let computer = FakeKeepAwakeComputer(enabled: false)
        let model = await loaded(computer)
        await computer.configure(holds: true, holdsReads: true, readsAhead: true)
        let save = model.setEnabled(true, transport: computer)
        await waitForHeldCall(on: computer)
        let read = Task { await model.load(computerId: "mac-a", transport: computer) }
        await waitForHeldCall(on: computer, count: 2)

        await computer.releaseFirst()
        await save?.value
        XCTAssertEqual(model.isOn, true)
        await computer.release()
        await read.value

        XCTAssertEqual(model.isOn, true, "The switch went back to what it was before the save")
        XCTAssertEqual(model.status?.revision, "r2")
    }

    /// A load can be reading its saved copy back when the page moves on.
    func testALoadLeftBehindWhileReadingItsSavedCopySaysNothingOfThisComputer() async throws {
        let root = FileManager.default.temporaryDirectory
            .appending(path: "aiden-keep-awake-left-\(UUID().uuidString)", directoryHint: .isDirectory)
        defer { try? FileManager.default.removeItem(at: root) }
        let model = AidenKeepAwakeModel(snapshotCache: AidenReadSnapshotCache(root: root))
        let first = FakeKeepAwakeComputer(enabled: true, revision: "a1")
        let other = FakeKeepAwakeComputer(enabled: false, revision: "b1")
        await other.configure(holdsReads: true)

        let left = Task { await model.load(computerId: "mac-a", deviceId: "phone-a", transport: first) }
        let shown = Task { await model.load(computerId: "mac-b", deviceId: "phone-b", transport: other) }
        await left.value
        await waitForHeldCall(on: other)

        XCTAssertNil(model.status, "One computer's setting showed on another's page")
        XCTAssertTrue(model.isLoading)
        await other.release()
        await shown.value
        XCTAssertEqual(model.status?.revision, "b1")
    }

    func testALoadLeftBehindWithNoConnectionLeavesThisComputersRow() async throws {
        let root = FileManager.default.temporaryDirectory
            .appending(path: "aiden-keep-awake-left-\(UUID().uuidString)", directoryHint: .isDirectory)
        defer { try? FileManager.default.removeItem(at: root) }
        let model = AidenKeepAwakeModel(snapshotCache: AidenReadSnapshotCache(root: root))
        let other = FakeKeepAwakeComputer(enabled: false, revision: "b1")
        await other.configure(holdsReads: true)

        let left = Task { await model.load(computerId: "mac-a", deviceId: "phone-a", transport: nil) }
        let shown = Task { await model.load(computerId: "mac-b", deviceId: "phone-b", transport: other) }
        await left.value
        await waitForHeldCall(on: other)

        XCTAssertFalse(model.isUnavailable)
        XCTAssertTrue(model.showsRow)
        await other.release()
        await shown.value
        XCTAssertEqual(model.isOn, false)
    }

    func testColdOpenHydratesCachedKeepAwakeBeforeLiveReadCompletes() async throws {
        let root = FileManager.default.temporaryDirectory
            .appending(path: "aiden-keep-awake-swr-\(UUID().uuidString)", directoryHint: .isDirectory)
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = AidenReadSnapshotCache(root: root)

        let computer = FakeKeepAwakeComputer(enabled: true, revision: "r1")
        let first = AidenKeepAwakeModel(snapshotCache: cache)
        await first.load(computerId: "mac-a", deviceId: "phone-1", transport: computer)
        XCTAssertEqual(first.isOn, true)

        // Wait briefly for the detached snapshot save to hit disk.
        for _ in 0..<50 {
            if await cache.load(
                AidenKeepAwakeStatus.self,
                key: AidenReadSnapshotKey.keepAwake,
                instanceId: "mac-a",
                deviceId: "phone-1"
            ) != nil {
                break
            }
            try await Task.sleep(for: .milliseconds(10))
        }

        // Cold open on a fresh model while live read is held shows cached state without loading flicker.
        await computer.configure(holdsReads: true)
        await computer.changeOnComputer(enabled: false)
        let second = AidenKeepAwakeModel(snapshotCache: cache)
        let refresh = Task {
            await second.load(computerId: "mac-a", deviceId: "phone-1", transport: computer)
        }
        await waitForHeldCall(on: computer)
        XCTAssertTrue(second.showsRow)
        XCTAssertFalse(second.isLoading)
        XCTAssertEqual(second.isOn, true, "Cached setting paints immediately before the live read settles")

        await computer.release()
        await refresh.value
        XCTAssertEqual(second.isOn, false, "Live read replaces the cached setting once it lands")
    }

    func testTogglingKeepAwakeUpdatesPersistedSnapshotForFreshModel() async throws {
        let root = FileManager.default.temporaryDirectory
            .appending(path: "aiden-keep-awake-toggle-\(UUID().uuidString)", directoryHint: .isDirectory)
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = AidenReadSnapshotCache(root: root)

        let computer = FakeKeepAwakeComputer(enabled: false, revision: "r1")
        let first = AidenKeepAwakeModel(snapshotCache: cache)
        await first.load(computerId: "mac-a", deviceId: "phone-1", transport: computer)
        XCTAssertEqual(first.isOn, false)

        await first.setEnabled(true, transport: computer)?.value
        XCTAssertEqual(first.isOn, true)
        XCTAssertEqual(first.status?.revision, "r2")

        var persistedOn: AidenReadSnapshot<AidenKeepAwakeStatus>?
        for _ in 0..<50 {
            if let loaded = await cache.load(
                AidenKeepAwakeStatus.self,
                key: AidenReadSnapshotKey.keepAwake,
                instanceId: "mac-a",
                deviceId: "phone-1"
            ), loaded.payload.revision == "r2" {
                persistedOn = loaded
                break
            }
            try await Task.sleep(for: .milliseconds(10))
        }
        XCTAssertEqual(persistedOn?.payload.enabled, true)
        XCTAssertEqual(persistedOn?.serverRevision, "r2")

        let reopenedOn = AidenKeepAwakeModel(snapshotCache: cache)
        await reopenedOn.load(computerId: "mac-a", deviceId: "phone-1", transport: nil)
        XCTAssertTrue(reopenedOn.showsRow)
        XCTAssertFalse(reopenedOn.isLoading)
        XCTAssertEqual(reopenedOn.isOn, true, "Fresh model hydrates the toggled-on value from disk")
        XCTAssertEqual(reopenedOn.status?.revision, "r2")

        await first.setEnabled(false, transport: computer)?.value
        XCTAssertEqual(first.isOn, false)
        XCTAssertEqual(first.status?.revision, "r3")

        var persistedOff: AidenReadSnapshot<AidenKeepAwakeStatus>?
        for _ in 0..<50 {
            if let loaded = await cache.load(
                AidenKeepAwakeStatus.self,
                key: AidenReadSnapshotKey.keepAwake,
                instanceId: "mac-a",
                deviceId: "phone-1"
            ), loaded.payload.revision == "r3" {
                persistedOff = loaded
                break
            }
            try await Task.sleep(for: .milliseconds(10))
        }
        XCTAssertEqual(persistedOff?.payload.enabled, false)
        XCTAssertEqual(persistedOff?.serverRevision, "r3")

        let reopenedOff = AidenKeepAwakeModel(snapshotCache: cache)
        await reopenedOff.load(computerId: "mac-a", deviceId: "phone-1", transport: nil)
        XCTAssertTrue(reopenedOff.showsRow)
        XCTAssertFalse(reopenedOff.isLoading)
        XCTAssertEqual(reopenedOff.isOn, false, "Fresh model hydrates the toggled-off value from disk")
        XCTAssertEqual(reopenedOff.status?.revision, "r3")
    }

    func testPurgeWhileKeepAwakeLoadIsInFlightPreventsPostPurgeResurrection() async throws {
        let root = FileManager.default.temporaryDirectory
            .appending(path: "aiden-keep-awake-purge-\(UUID().uuidString)", directoryHint: .isDirectory)
        defer { try? FileManager.default.removeItem(at: root) }
        let cache = AidenReadSnapshotCache(root: root)

        let computer = FakeKeepAwakeComputer(enabled: true, revision: "r1")
        await computer.configure(holdsReads: true)
        let model = AidenKeepAwakeModel(snapshotCache: cache)
        let loadTask = Task {
            await model.load(computerId: "mac-a", deviceId: "phone-1", transport: computer)
        }
        await waitForHeldCall(on: computer)

        // Forget/purge the installation while GET /server/keep-awake is still in flight.
        cache.invalidateFence(for: "mac-a")
        await cache.purge(instanceId: "mac-a")

        await computer.release()
        await loadTask.value
        try await Task.sleep(for: .milliseconds(50))

        let resurrected = await cache.load(
            AidenKeepAwakeStatus.self,
            key: AidenReadSnapshotKey.keepAwake,
            instanceId: "mac-a",
            deviceId: "phone-1"
        )
        XCTAssertNil(resurrected, "A response landing after purge must not recreate deleted instance snapshots")
    }

    func testKeepAwakeMovesEachStateOneWay() {
        typealias Machine = AidenKeepAwakeMachine
        func status(_ enabled: Bool, supported: Bool = true) -> AidenKeepAwakeStatus {
            AidenKeepAwakeStatus(revision: "r-\(enabled)", supported: supported, enabled: enabled, active: false)
        }
        func machine(after events: Machine.Event...) -> Machine {
            var machine = Machine()
            for event in events { _ = machine.handle(event) }
            return machine
        }
        let off = status(false), on = status(true), unsupported = status(false, supported: false)
        // Token 1 is the computer's, 2 its first read, 3 the save.
        let unread = machine(after: .computerChanged(1))
        let loading = machine(after: .computerChanged(1), .readBegan(2))
        let unavailable = machine(after: .computerChanged(1), .outOfReach)
        let ready = machine(after: .computerChanged(1), .read(2, off))
        let saving = machine(after: .computerChanged(1), .read(2, off), .flipped(true, 3))
        XCTAssertEqual(unread.state, .unread)
        XCTAssertEqual(loading.state, .loading(2))
        XCTAssertEqual(unavailable.state, .unavailable)
        XCTAssertEqual(ready.state, .ready(off, note: nil))
        XCTAssertEqual(saving.state, .saving(from: off, to: true, 3))
        XCTAssertEqual([unread, loading, unavailable, ready, saving].map(\.isLoading), [false, true, false, false, false])
        XCTAssertEqual([unread, loading, unavailable, ready, saving].map(\.isUnavailable), [false, false, true, false, false])
        XCTAssertTrue(machine(after: .computerChanged(1), .read(2, unsupported)).isUnavailable)

        let moves: [(Machine, Machine.Event, Machine.State, [Machine.Effect])] = [
            (unread, .readBegan(4), .loading(4), []),
            (loading, .readBegan(4), .loading(4), []),
            (unavailable, .readBegan(4), .unavailable, []),
            (ready, .readBegan(4), .ready(off, note: nil), []),
            (saving, .readBegan(4), .saving(from: off, to: true, 3), []),
            (unread, .foundSavedCopy(4, on), .ready(on, note: nil), []),
            (loading, .foundSavedCopy(4, on), .ready(on, note: nil), []),
            (unavailable, .foundSavedCopy(4, on), .ready(on, note: nil), []),
            (ready, .foundSavedCopy(4, on), .ready(off, note: nil), []),
            (saving, .foundSavedCopy(4, on), .saving(from: off, to: true, 3), []),
            (unread, .read(4, on), .ready(on, note: nil), [.keepCopy(on)]),
            (loading, .read(2, on), .ready(on, note: nil), [.keepCopy(on)]),
            (unavailable, .read(4, on), .ready(on, note: nil), [.keepCopy(on)]),
            (ready, .read(4, on), .ready(on, note: nil), [.keepCopy(on)]),
            (saving, .read(4, on), .saving(from: off, to: true, 3), []),
            (loading, .readFailed(2), .unavailable, []),
            (ready, .readFailed(4), .ready(off, note: nil), []),
            (loading, .readStopped(2), .unread, []),
            (loading, .readFoundNoRoute(2), .unavailable, [.dropCopy]),
            (ready, .readFoundNoRoute(4), .unavailable, [.dropCopy]),
            (saving, .readFoundNoRoute(4), .saving(from: off, to: true, 3), []),
            (unread, .outOfReach, .unavailable, []),
            (loading, .outOfReach, .unavailable, []),
            (ready, .outOfReach, .ready(off, note: nil), []),
            (ready, .flipped(true, 4), .saving(from: off, to: true, 4), [.save(true, over: off, 4)]),
            (ready, .flipped(false, 4), .ready(off, note: nil), []),
            (ready, .flippedOutOfReach(true), .ready(off, note: AidenKeepAwakeModel.notConnected), []),
            (ready, .flippedOutOfReach(false), .ready(off, note: nil), []),
            (saving, .saved(3, on), .ready(on, note: nil), [.keepCopy(on)]),
            (saving, .saveRefused(3), .ready(off, note: AidenKeepAwakeModel.couldNotSave), []),
            (saving, .saveReread(3, fresh: on, note: nil), .ready(on, note: nil), [.keepCopy(on)]),
            (saving, .saveReread(3, fresh: nil, note: "Unread"), .ready(off, note: "Unread"), []),
            (saving, .saveFoundNoRoute(3), .unavailable, [.dropCopy]),
        ] + [unread, loading, unavailable, ready, saving].map { ($0, .computerChanged(5), .unread, []) }
        for (from, event, state, effects) in moves {
            var machine = from
            XCTAssertEqual(machine.handle(event), effects, "\(event) in \(from.state)")
            XCTAssertEqual(machine.state, state, "\(event) in \(from.state)")
        }

        _ = AidenMachineTrace.take(from: Machine.self)
        // Token 1 is from before this computer, and 9 is no save of its.
        let stale: [Machine.Event] = [
            .foundSavedCopy(1, on), .read(1, on), .readFailed(1), .readStopped(1), .readFoundNoRoute(1),
            .saved(9, on), .saveRefused(9), .saveReread(9, fresh: on, note: nil), .saveFoundNoRoute(9),
        ]
        for from in [unread, loading, unavailable, ready, saving] {
            for event in stale {
                var machine = from
                XCTAssertEqual(machine.handle(event), [], "\(event) in \(from.state)")
                XCTAssertEqual(machine, from, "A late \(event) changed \(from.state)")
            }
        }
        // A read from before the save stays old once the save is through.
        var saved = saving
        _ = saved.handle(.saved(3, on))
        XCTAssertEqual(saved.handle(.read(2, off)), [])
        XCTAssertEqual(saved.state, .ready(on, note: nil))
        XCTAssertEqual(AidenMachineTrace.take(from: Machine.self), [])

        for from in [unread, loading, unavailable, saving] {
            for event in [Machine.Event.flipped(true, 9), .flippedOutOfReach(true)] {
                var machine = from
                XCTAssertEqual(machine.handle(event), [], "\(event) in \(from.state)")
                XCTAssertEqual(machine, from)
                XCTAssertEqual(AidenMachineTrace.take(from: Machine.self).count, 1, "\(event) in \(from.state)")
            }
        }
    }
}
