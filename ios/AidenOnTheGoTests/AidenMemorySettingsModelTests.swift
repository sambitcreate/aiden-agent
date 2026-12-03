import XCTest
@testable import AidenOnTheGo

/// A computer's memory route. Writes can be held until released, and a held
/// write that finds its task cancelled throws as URLSession's would.
private actor FakeMemoryComputer: AidenMemorySettingsTransport {
    struct Refusal: LocalizedError {
        var errorDescription: String? { "The computer changed memory elsewhere." }
    }

    private(set) var stored: AidenMemorySettings
    private(set) var writes: [(revision: String, enabled: Bool)] = []
    private(set) var reads = 0
    private var refusesWrites = false
    /// Saves the write, then reports a cancellation: the answer never arrives.
    private var dropsAnswers = false
    private var holdsWrites = false
    private var holdsReads = false
    private var held: [CheckedContinuation<Void, Never>] = []

    init(enabled: Bool, revision: String = "r1") {
        stored = AidenMemorySettings(enabled: enabled, revision: revision)
    }

    func configure(refuses: Bool = false, dropsAnswers: Bool = false, holds: Bool = false, holdsReads: Bool = false) {
        refusesWrites = refuses
        self.dropsAnswers = dropsAnswers
        holdsWrites = holds
        self.holdsReads = holdsReads
    }

    var heldCount: Int { held.count }

    func release() {
        holdsWrites = false
        holdsReads = false
        let waiting = held
        held = []
        waiting.forEach { $0.resume() }
    }

    func memorySettings() async throws -> AidenMemorySettings {
        reads += 1
        if holdsReads {
            await withCheckedContinuation { held.append($0) }
        }
        return stored
    }

    func updateMemorySettings(revision: String, enabled: Bool) async throws -> AidenMemorySettings {
        writes.append((revision, enabled))
        if holdsWrites {
            await withCheckedContinuation { held.append($0) }
        }
        try Task.checkCancellation()
        if refusesWrites { throw Refusal() }
        stored = AidenMemorySettings(enabled: enabled, revision: "r\(writes.count + 1)")
        if dropsAnswers { throw CancellationError() }
        return stored
    }
}

@MainActor
final class AidenMemorySettingsModelTests: XCTestCase {
    private func loaded(_ computer: FakeMemoryComputer, id: String = "mac-a") async -> AidenMemorySettingsModel {
        let model = AidenMemorySettingsModel()
        await model.load(computerId: id, transport: computer)
        return model
    }

    private func waitForHeldCall(on computer: FakeMemoryComputer) async {
        for _ in 0..<200 where await computer.heldCount == 0 {
            await Task.yield()
        }
    }

    func testAFlipShowsAtOnceAndKeepsTheComputersAnswer() async {
        let computer = FakeMemoryComputer(enabled: true)
        let model = await loaded(computer)
        XCTAssertEqual(model.isOn, true)

        let save = model.setEnabled(false, transport: computer)
        XCTAssertEqual(model.isOn, false, "The switch moves before the computer answers")
        await save?.value

        XCTAssertEqual(model.settings, AidenMemorySettings(enabled: false, revision: "r2"))
        XCTAssertNil(model.pendingEnabled)
        XCTAssertNil(model.errorMessage)
        let writes = await computer.writes
        XCTAssertEqual(writes.map(\.revision), ["r1"], "The write carries the revision it was made over")
    }

    func testARefusalPutsTheSwitchBackAndSaysWhy() async {
        let computer = FakeMemoryComputer(enabled: true)
        let model = await loaded(computer)
        await computer.configure(refuses: true)

        await model.setEnabled(false, transport: computer)?.value

        XCTAssertEqual(model.isOn, true)
        XCTAssertEqual(model.errorMessage, "The computer changed memory elsewhere.")
    }

    /// Leaving Settings cancels the page's tasks. The save isn't one of them,
    /// so the change the switch showed reaches the computer.
    func testLeavingThePageDoesNotCancelTheSave() async {
        let computer = FakeMemoryComputer(enabled: true)
        let model = await loaded(computer)
        await computer.configure(holds: true)

        // The page waits on the save, as a view task would, and goes away.
        let page = Task { @MainActor in
            await model.setEnabled(false, transport: computer)?.value
        }
        await waitForHeldCall(on: computer)
        page.cancel()
        await computer.release()
        await page.value

        XCTAssertEqual(model.isOn, false)
        XCTAssertNil(model.errorMessage)
        let stored = await computer.stored
        XCTAssertFalse(stored.enabled, "The computer saved the change")
    }

    /// An answer lost to a cancellation isn't a refusal: the computer is asked
    /// what it holds, and no error shows.
    func testALostAnswerAsksTheComputerInsteadOfReverting() async {
        let computer = FakeMemoryComputer(enabled: true)
        let model = await loaded(computer)
        await computer.configure(dropsAnswers: true)

        await model.setEnabled(false, transport: computer)?.value

        XCTAssertEqual(model.isOn, false, "The computer saved it, so the switch stays off")
        XCTAssertNil(model.errorMessage)
    }

    func testASecondFlipWhileSavingSendsNothing() async {
        let computer = FakeMemoryComputer(enabled: true)
        let model = await loaded(computer)
        await computer.configure(holds: true)

        let save = model.setEnabled(false, transport: computer)
        XCTAssertNil(model.setEnabled(true, transport: computer))
        await waitForHeldCall(on: computer)
        await computer.release()
        await save?.value

        let writes = await computer.writes
        XCTAssertEqual(writes.count, 1)
        XCTAssertEqual(model.isOn, false)
    }

    func testReadingTheSameComputerAgainKeepsItsValueOnScreen() async {
        let computer = FakeMemoryComputer(enabled: false)
        let model = await loaded(computer)

        await computer.configure(holdsReads: true)
        let reload = Task { await model.load(computerId: "mac-a", transport: computer) }
        await waitForHeldCall(on: computer)
        XCTAssertEqual(model.isOn, false, "No loading switch while the same computer is read again")
        await computer.release()
        await reload.value
        let reads = await computer.reads
        XCTAssertEqual(reads, 2)
    }

    /// Default computer moved: Memory shows the new computer's switch, and the
    /// old computer's late answer doesn't land on it.
    func testAnotherComputerStartsFreshAndDropsTheOldAnswer() async {
        let first = FakeMemoryComputer(enabled: true)
        let second = FakeMemoryComputer(enabled: true, revision: "b1")
        let model = await loaded(first)
        await first.configure(holds: true)

        let save = model.setEnabled(false, transport: first)
        await waitForHeldCall(on: first)
        await second.configure(holdsReads: true)
        let switching = Task { await model.load(computerId: "mac-b", transport: second) }
        await waitForHeldCall(on: second)
        XCTAssertNil(model.isOn, "Another computer's switch starts from loading")
        await second.release()
        await switching.value
        await first.release()
        await save?.value

        XCTAssertEqual(model.settings, AidenMemorySettings(enabled: true, revision: "b1"))
        XCTAssertNil(model.pendingEnabled)

        await model.setEnabled(false, transport: second)?.value
        let writes = await second.writes
        XCTAssertEqual(writes.map(\.revision), ["b1"], "A flip after the switch uses the new computer's revision")
    }

    func testNoConnectionSaysSoUntilTheComputerAnswers() async {
        let model = AidenMemorySettingsModel()
        await model.load(computerId: "mac-a", transport: nil)
        XCTAssertNil(model.isOn)
        XCTAssertEqual(model.errorMessage, AidenMemorySettingsModel.notConnected)

        await model.load(computerId: "mac-a", transport: FakeMemoryComputer(enabled: true))
        XCTAssertEqual(model.isOn, true)
        XCTAssertNil(model.errorMessage)
    }
}
