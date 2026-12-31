import XCTest
@testable import AidenOnTheGo

final class AidenMachineTraceTests: XCTestCase {
    private enum Door {
        enum State { case open, locked(code: String) }
        enum Event { case push, say(String) }
    }
    private enum Window {}

    override func setUp() {
        super.setUp()
        _ = AidenMachineTrace.take(from: Door.self)
        _ = AidenMachineTrace.take(from: Window.self)
    }

    func testARefusedEventIsRecordedForItsMachineWithoutWhatItCarried() {
        AidenMachineTrace.refused(Door.Event.say("the secret"), in: Door.State.locked(code: "1234"), by: Door.self)
        AidenMachineTrace.refused(Door.Event.push, in: Door.State.open, by: Window.self)

        XCTAssertEqual(AidenMachineTrace.take(from: Door.self), [.init(machine: "Door", state: "locked", event: "say")])
        XCTAssertEqual(AidenMachineTrace.take(from: Door.self), [], "Taking left the refusal behind")
        XCTAssertEqual(AidenMachineTrace.take(from: Window.self), [.init(machine: "Window", state: "open", event: "push")])
    }

    func testOnlyTheNewestRefusalsAreKept() {
        for _ in 0..<(AidenMachineTrace.limit + 5) {
            AidenMachineTrace.refused(Door.Event.push, in: Door.State.open, by: Door.self)
        }
        XCTAssertEqual(AidenMachineTrace.take(from: Door.self).count, AidenMachineTrace.limit)
    }
}

@MainActor
final class AidenTaskSlotTests: XCTestCase {
    private var slot = AidenTaskSlot<Int>()

    func testAReplacedTaskIsCancelledAndCannotClearItsSuccessor() async {
        var endedCancelled: [Bool] = []
        let first = slot.start(1) { [unowned self] in
            try? await Task.sleep(for: .seconds(60))
            endedCancelled.append(Task.isCancelled)
            slot.finish(1)
        }
        let gate = AsyncStream<Void>.makeStream()
        let second = slot.start(2) { [unowned self] in
            for await _ in gate.stream { break }
            endedCancelled.append(Task.isCancelled)
            slot.finish(2)
        }

        await first.value
        XCTAssertEqual(endedCancelled, [true])
        XCTAssertEqual(slot.token, 2, "The replaced task cleared its successor")
        XCTAssertTrue(slot.isRunning)

        gate.continuation.yield()
        await second.value
        XCTAssertEqual(endedCancelled, [true, false])
        XCTAssertFalse(slot.isRunning)
        XCTAssertNil(slot.task)
    }

    func testCancellingHandsBackTheTaskToJoin() async {
        var sawCancellation = false
        slot.start(7) {
            try? await Task.sleep(for: .seconds(60))
            sawCancellation = Task.isCancelled
        }
        let task = slot.cancel()
        XCTAssertFalse(slot.isRunning)
        await task?.value
        XCTAssertTrue(sawCancellation)
        XCTAssertFalse(slot.finish(7))
        XCTAssertNil(slot.cancel())
    }
}

final class AidenReadPhaseTests: XCTestCase {
    private typealias Phase = AidenReadPhase<Int>

    /// Every settled state, reached the way an owner reaches it.
    private var settledPhases: [Phase] {
        var loaded = Phase()
        loaded.adopt(1)
        var failed = Phase()
        failed.fail(failed.begin(), "No")
        var failedOverValue = loaded
        failedOverValue.fail(failedOverValue.begin(), "No")
        return [Phase(), loaded, failed, failedOverValue]
    }

    func testAReadEndsInAValueOrAFailureOverTheLastValue() {
        var phase = Phase()
        let first = phase.begin()
        XCTAssertTrue(phase.isLoading)
        XCTAssertNil(phase.value)
        XCTAssertTrue(phase.finish(first, 1))
        XCTAssertEqual(phase.state, .settled(.loaded(1)))

        let second = phase.begin()
        XCTAssertEqual(phase.value, 1, "A reload hid the last value")
        XCTAssertTrue(phase.fail(second, "No"))
        XCTAssertEqual(phase.state, .settled(.failed("No", last: 1)))
        XCTAssertEqual(phase.value, 1)

        let third = phase.begin()
        XCTAssertEqual(phase.failure, "No", "A reload hid the failure before it ended")
        phase.finish(third, 2)
        XCTAssertNil(phase.failure)
        XCTAssertEqual(phase.value, 2)
    }

    func testAStaleReadChangesNothingFromAnyState() {
        for settled in settledPhases {
            var replaced = settled
            let old = replaced.begin()
            _ = replaced.begin()
            var voided = settled
            let dropped = voided.begin()
            voided.void()
            XCTAssertEqual(voided, settled, "Voiding a read changed what showed")

            for (start, token) in [(settled, UUID()), (replaced, old), (voided, dropped)] {
                var phase = start
                XCTAssertFalse(phase.finish(token, 9))
                XCTAssertFalse(phase.fail(token, "Late"))
                XCTAssertFalse(phase.cancel(token))
                XCTAssertEqual(phase, start)
            }
        }
    }

    func testACancelledReadLeavesWhatShowedBeforeIt() {
        for settled in settledPhases {
            var phase = settled
            XCTAssertTrue(phase.cancel(phase.begin()))
            XCTAssertEqual(phase, settled)
        }
    }

    func testASavedCopyShowsWhileTheReadIsStillOut() {
        var phase = Phase()
        let token = phase.begin()
        phase.adopt(1)
        XCTAssertTrue(phase.isLoading)
        XCTAssertEqual(phase.value, 1)
        phase.fail(token, "No")
        XCTAssertEqual(phase.value, 1)
        phase.clear()
        XCTAssertEqual(phase, Phase())
    }
}

final class AidenKeyedRequestTests: XCTestCase {
    private typealias Requests = AidenKeyedRequest<String>

    private func requests(after outcome: Requests.Outcome?) -> Requests {
        var requests = Requests()
        if let outcome { requests.settle("a", requests.begin("a"), outcome) }
        return requests
    }

    func testEachOutcomeFromUnaskedAndWhetherItIsDueAgain() {
        let expected: [(Requests.Outcome?, Requests.Phase?, Bool)] = [
            (nil, nil, true),
            (.answered, .answered(refreshing: nil), false),
            (.failed, .failed, true),
            (.unsupported, .unsupported, false),
            (.cancelled, nil, true),
        ]
        for (outcome, phase, isDue) in expected {
            let requests = requests(after: outcome)
            XCTAssertEqual(requests.phases["a"], phase)
            XCTAssertEqual(requests.isDue("a"), isDue, "\(String(describing: outcome))")
        }
    }

    func testAnAnswerStandsWhileItIsAskedAgain() {
        var requests = requests(after: .answered)
        let token = requests.begin("a")
        XCTAssertEqual(requests.phases["a"], .answered(refreshing: token))
        XCTAssertFalse(requests.isDue("a"))
        requests.settle("a", token, .cancelled)
        XCTAssertEqual(requests.phases["a"], .answered(refreshing: nil))
        requests.settle("a", requests.begin("a"), .failed)
        XCTAssertEqual(requests.phases["a"], .failed)
    }

    /// A request that never ends must not keep the key from being asked again.
    func testANewRequestTakesOverFromOneStillOut() {
        var requests = Requests()
        let first = requests.begin("a")
        XCTAssertTrue(requests.isDue("a"))
        let second = requests.begin("a")
        XCTAssertFalse(requests.settle("a", first, .failed))
        XCTAssertEqual(requests.phases["a"], .asking(second))
        XCTAssertTrue(requests.settle("a", second, .answered))
    }

    func testAStaleTokenChangesNothingInAnyPhase() {
        var asking = Requests()
        _ = asking.begin("a")
        var refreshing = requests(after: .answered)
        _ = refreshing.begin("a")
        let phases = [nil, .answered, .failed, .unsupported].map { requests(after: $0) } + [asking, refreshing]
        for start in phases {
            for outcome in [Requests.Outcome.answered, .failed, .unsupported, .cancelled] {
                var requests = start
                XCTAssertFalse(requests.settle("a", 999, outcome))
                XCTAssertEqual(requests, start)
            }
        }
    }

    func testForgettingDropsAnAnswerOnItsWayAndLeavesOtherKeys() {
        var requests = Requests()
        let a = requests.begin("a")
        let b = requests.begin("b")
        requests.forget { $0 == "a" }
        XCTAssertFalse(requests.settle("a", a, .answered))
        XCTAssertNil(requests.phases["a"])
        XCTAssertTrue(requests.settle("b", b, .answered))
    }
}

final class AidenKeyedReadCacheTests: XCTestCase {
    private struct Ref: Identifiable, Equatable, Sendable {
        let id: String
        var digest = "1"
    }
    private typealias Cache = AidenKeyedReadCache<Ref, Int>

    private let a = Ref(id: "a")
    private let b = Ref(id: "b")

    private func loaded(_ value: Int) throws -> Cache {
        var cache = Cache(limit: 2)
        cache.finish(a, try XCTUnwrap(cache.begin(a)), value)
        return cache
    }

    func testAValueStaysThroughARereadAndGoesWhenItFails() throws {
        var cache = try loaded(1)
        let token = try XCTUnwrap(cache.begin(a))
        XCTAssertEqual(cache.values, ["a": 1])
        XCTAssertTrue(cache.fail(a, token))
        XCTAssertEqual(cache.values, [:])
        XCTAssertTrue(cache.isTracking(a), "A failed read forgot the reference")
    }

    func testOutOfOrderAnswersKeepTheNewestRead() throws {
        var cache = Cache(limit: 2)
        let first = try XCTUnwrap(cache.begin(a))
        let second = try XCTUnwrap(cache.begin(a))
        XCTAssertTrue(cache.finish(a, second, 2))
        XCTAssertFalse(cache.finish(a, first, 1))
        XCTAssertFalse(cache.fail(a, first))
        XCTAssertEqual(cache.values, ["a": 2])
    }

    func testAValueLearnedAnotherWayDropsTheReadItOvertook() throws {
        var cache = try loaded(1)
        let read = try XCTUnwrap(cache.begin(a))
        cache.finish(a, try XCTUnwrap(cache.begin(a)), 5)
        XCTAssertFalse(cache.finish(a, read, 1))
        XCTAssertEqual(cache.values, ["a": 5])
    }

    func testANewPassKeepsValuesAndDropsReads() throws {
        var cache = try loaded(1)
        let read = try XCTUnwrap(cache.begin(b))
        let pass = cache.pass
        XCTAssertNotEqual(cache.beginPass(), pass)
        XCTAssertFalse(cache.finish(b, read, 2))
        XCTAssertEqual(cache.values, ["a": 1])
        XCTAssertEqual(Set(cache.refs.map(\.id)), ["a", "b"])
    }

    func testClearingKeepsReferencesAndRemovingDoesNot() throws {
        var cache = try loaded(1)
        let read = try XCTUnwrap(cache.begin(a))
        let pass = cache.pass
        cache.clearValues()
        XCTAssertNotEqual(cache.pass, pass)
        XCTAssertFalse(cache.finish(a, read, 2))
        XCTAssertEqual(cache.values, [:])
        XCTAssertTrue(cache.isTracking(a))

        let next = try XCTUnwrap(cache.begin(a))
        cache.remove(a)
        XCTAssertFalse(cache.finish(a, next, 2))
        XCTAssertEqual(cache.refs, [])
    }

    func testAFullCacheTakesNoNewReferenceButReadsTheOnesItHas() throws {
        var cache = try loaded(1)
        XCTAssertNotNil(cache.begin(b))
        XCTAssertNil(cache.begin(Ref(id: "c")))
        XCTAssertNotNil(cache.begin(a))
    }

    func testAReadForAnEarlierVersionOfAReferenceIsDropped() throws {
        var cache = Cache(limit: 2)
        let old = try XCTUnwrap(cache.begin(a))
        let changed = Ref(id: "a", digest: "2")
        let new = try XCTUnwrap(cache.begin(changed))
        XCTAssertFalse(cache.finish(a, old, 1))
        XCTAssertFalse(cache.finish(a, new, 1))
        XCTAssertFalse(cache.isTracking(a))
        XCTAssertTrue(cache.finish(changed, new, 2))
    }
}

final class AidenPendingEditsTests: XCTestCase {
    private struct Remove: AidenPendingEdit {
        let row: String
        func applied(to value: [String]) -> [String] { value.filter { $0 != row } }
    }
    private typealias Edits = AidenPendingEdits<Remove>

    private func edits(_ rows: [String]) -> Edits {
        var edits = Edits()
        edits.adopt(rows, readAt: edits.readMark)
        return edits
    }

    func testAFailedEditComesBackWithoutTouchingTheOthers() {
        var edits = edits(["a", "b", "c"])
        let a = edits.enqueue(Remove(row: "a"))
        let b = edits.enqueue(Remove(row: "b"))
        XCTAssertEqual(edits.shown, ["c"])

        XCTAssertTrue(edits.fail(a))
        XCTAssertEqual(edits.shown, ["a", "c"])
        XCTAssertTrue(edits.fail(b))
        XCTAssertEqual(edits.shown, ["a", "b", "c"])
        XCTAssertEqual(edits.confirmed, ["a", "b", "c"])
    }

    func testAnAnswerToOneEditLeavesTheNextOneShowing() {
        var edits = edits(["a", "b", "c"])
        let a = edits.enqueue(Remove(row: "a"))
        let b = edits.enqueue(Remove(row: "b"))
        XCTAssertTrue(edits.succeed(a, with: ["b", "c"]))
        XCTAssertEqual(edits.shown, ["c"], "The first answer brought the second edit's row back")
        XCTAssertTrue(edits.succeed(b, with: ["c"]))
        XCTAssertEqual(edits.confirmed, ["c"])
        XCTAssertTrue(edits.pending.isEmpty)
    }

    func testAnOlderEditAnsweredLastDoesNotReplaceTheNewerAnswer() {
        var edits = edits(["a", "b", "c"])
        let a = edits.enqueue(Remove(row: "a"))
        let b = edits.enqueue(Remove(row: "b"))
        XCTAssertTrue(edits.succeed(b, with: ["c"]))
        XCTAssertFalse(edits.succeed(a, with: ["b", "c"]))
        XCTAssertEqual(edits.shown, ["c"])
        XCTAssertTrue(edits.pending.isEmpty)
    }

    func testAReadIsLaidUnderPendingEditsAndDroppedOnceOneWasAnswered() {
        var edits = edits(["a", "b"])
        let mark = edits.readMark
        let a = edits.enqueue(Remove(row: "a"))
        XCTAssertTrue(edits.adopt(["a", "b", "d"], readAt: mark))
        XCTAssertEqual(edits.shown, ["b", "d"])

        XCTAssertTrue(edits.succeed(a, with: ["b", "d"]))
        XCTAssertFalse(edits.adopt(["a", "b", "d"], readAt: mark), "A read from before the answer undid it")
        XCTAssertEqual(edits.shown, ["b", "d"])
    }

    func testAnEditThatIsNotPendingChangesNothing() {
        var edits = edits(["a"])
        let a = edits.enqueue(Remove(row: "a"))
        edits.fail(a)
        let start = edits
        XCTAssertFalse(edits.fail(a))
        XCTAssertFalse(edits.succeed(a, with: []))
        XCTAssertEqual(edits, start)
    }

    func testAnEditBeforeAnythingWasReadShowsOnceItIs() {
        var edits = Edits()
        _ = edits.enqueue(Remove(row: "a"))
        XCTAssertNil(edits.shown)
        edits.adopt(["a", "b"], readAt: edits.readMark)
        XCTAssertEqual(edits.shown, ["b"])
    }
}
