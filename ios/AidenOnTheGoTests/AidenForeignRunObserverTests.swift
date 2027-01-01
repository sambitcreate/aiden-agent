import Foundation
import XCTest
@testable import AidenOnTheGo

@MainActor
final class AidenForeignRunObserverTests: XCTestCase {
    private let sampleContext = AidenRemoteRequestContext(
        instanceId: "inst-1",
        deviceId: "dev-1",
        generation: 1,
        hostGeneration: 1,
        scope: .owner
    )

    private func decodeEvent(_ json: String) throws -> AidenRemoteRunEvent {
        try AidenRemoteJSONDecoder.decode(AidenRemoteRunEvent.self, from: Data(json.utf8))
    }

    private func startedEvent(runId: String, sequence: Int = 1) throws -> AidenRemoteRunEvent {
        try decodeEvent("""
        {"protocolVersion":1,"streamId":"\(runId)","sequence":\(sequence),"timestamp":"2026-11-24T00:00:00Z","type":"run.started","terminal":false,"payload":{"runId":"\(runId)","chatId":"chat-1","origin":"desktop"}}
        """)
    }

    private func textDeltaEvent(runId: String, sequence: Int, text: String) throws -> AidenRemoteRunEvent {
        try decodeEvent("""
        {"protocolVersion":1,"streamId":"\(runId)","sequence":\(sequence),"timestamp":"2026-11-24T00:00:01Z","type":"text_delta","terminal":false,"payload":{"text":"\(text)"}}
        """)
    }

    private func endedEvent(runId: String, sequence: Int, state: String = "done") throws -> AidenRemoteRunEvent {
        try decodeEvent("""
        {"protocolVersion":1,"streamId":"\(runId)","sequence":\(sequence),"timestamp":"2026-11-24T00:00:02Z","type":"run.ended","terminal":true,"payload":{"runId":"\(runId)","chatId":"chat-1","state":"\(state)"}}
        """)
    }

    private func serverError(_ status: Int, code: String) throws -> AidenRemoteClientError {
        let body = try AidenRemoteJSONDecoder.decode(
            AidenRemoteErrorEnvelope.Body.self,
            from: Data(#"{"code":"\#(code)","message":"Refused.","requestId":"req-1","retryable":false}"#.utf8)
        )
        return .server(statusCode: status, body: body)
    }

    private func makeHost(
        isRemoved: @escaping @MainActor () -> Bool = { false },
        isContextLive: @escaping @MainActor (AidenRemoteRequestContext) -> Bool = { _ in true },
        hasActiveStream: @escaping @MainActor () -> Bool = { false },
        isStarting: @escaping @MainActor () -> Bool = { false },
        openEventStream: @escaping @MainActor (AidenRemoteRequestContext, AidenForeignRunProjection?) throws -> AsyncThrowingStream<AidenRemoteRunEvent, Error>,
        handleCredentialRevocation: @escaping @MainActor (Error, AidenRemoteRequestContext) async -> Bool = { _, _ in false },
        reconcileChat: @escaping @MainActor (AidenRemoteRequestContext) async -> Bool = { _ in true },
        onGoLive: @escaping @MainActor (AidenForeignRunProjection, AidenRemoteRequestContext) async -> Void = { _, _ in },
        onPublishUpdate: @escaping @MainActor (AidenForeignRunProjection, Bool, AidenRemoteRequestContext) -> Void = { _, _, _ in },
        onPerformEffect: @escaping @MainActor (AidenForeignRunProjection.Effect, String, AidenRemoteRequestContext) async -> Bool = { effect, _, _ in
            if case .ended = effect { return true }
            return false
        },
        onReconnectExhaustedLive: @escaping @MainActor (String, AidenRemoteRequestContext) async -> Void = { _, _ in },
        onFlushBeforeQuietEnd: @escaping @MainActor () -> Void = {},
        onEndedQuietlyLive: @escaping @MainActor (AidenRemoteRunEndState?, Bool) -> Void = { _, _ in },
        onClearLiveOutput: @escaping @MainActor () -> Void = {},
        onClearLiveOutputAndPrompts: @escaping @MainActor () -> Void = {},
        onObservationFinished: @escaping @MainActor () -> Void = {}
    ) -> AidenForeignRunObserver.Host {
        AidenForeignRunObserver.Host(
            currencyInputs: { context in
                AidenForeignRunObserver.CurrencyInputs(
                    isTaskCancelled: Task.isCancelled,
                    isRemoved: isRemoved(),
                    isContextLive: isContextLive(context),
                    hasActiveStream: hasActiveStream(),
                    isStarting: isStarting()
                )
            },
            isRemoved: isRemoved,
            hasActiveStream: hasActiveStream,
            openEventStream: openEventStream,
            handleCredentialRevocation: handleCredentialRevocation,
            reconcileChat: reconcileChat,
            bumpTranscriptGeneration: {},
            onGoLive: onGoLive,
            onPublishUpdate: onPublishUpdate,
            onPerformEffect: onPerformEffect,
            onReconnectExhaustedLive: onReconnectExhaustedLive,
            onFlushBeforeQuietEnd: onFlushBeforeQuietEnd,
            onEndedQuietlyLive: onEndedQuietlyLive,
            onClearLiveOutput: onClearLiveOutput,
            onClearLiveOutputAndPrompts: onClearLiveOutputAndPrompts,
            onObservationFinished: onObservationFinished
        )
    }

    func testSixConditionCurrencyFenceRejectsEachViolationIndependently() {
        let observer = AidenForeignRunObserver()
        let currentGen = observer.generation

        let baseline = AidenForeignRunObserver.CurrencyInputs(
            isTaskCancelled: false,
            isRemoved: false,
            isContextLive: true,
            hasActiveStream: false,
            isStarting: false
        )
        XCTAssertTrue(observer.isCurrent(generation: currentGen, inputs: baseline))
        XCTAssertFalse(observer.isRecoveryFenced(inputs: baseline))

        // 1. Wrong generation
        XCTAssertFalse(observer.isCurrent(generation: currentGen &+ 1, inputs: baseline))
        // 2. Task cancelled
        XCTAssertFalse(observer.isCurrent(generation: currentGen, inputs: .init(
            isTaskCancelled: true, isRemoved: false, isContextLive: true, hasActiveStream: false, isStarting: false
        )))
        // 3. Chat removed
        XCTAssertFalse(observer.isCurrent(generation: currentGen, inputs: .init(
            isTaskCancelled: false, isRemoved: true, isContextLive: true, hasActiveStream: false, isStarting: false
        )))
        // 4. Context not live
        XCTAssertFalse(observer.isCurrent(generation: currentGen, inputs: .init(
            isTaskCancelled: false, isRemoved: false, isContextLive: false, hasActiveStream: false, isStarting: false
        )))
        // 5. Active owned stream
        XCTAssertFalse(observer.isCurrent(generation: currentGen, inputs: .init(
            isTaskCancelled: false, isRemoved: false, isContextLive: true, hasActiveStream: true, isStarting: false
        )))
        // 6. Starting a local send
        XCTAssertFalse(observer.isCurrent(generation: currentGen, inputs: .init(
            isTaskCancelled: false, isRemoved: false, isContextLive: true, hasActiveStream: false, isStarting: true
        )))

        // Recovery fence trips on active stream, starting, removed, cancelled, or dead context.
        XCTAssertTrue(observer.isRecoveryFenced(inputs: .init(
            isTaskCancelled: false, isRemoved: false, isContextLive: true, hasActiveStream: true, isStarting: false
        )))
        XCTAssertTrue(observer.isRecoveryFenced(inputs: .init(
            isTaskCancelled: false, isRemoved: false, isContextLive: true, hasActiveStream: false, isStarting: true
        )))
    }

    func testProbeBackoffFollows5s10s20s30sCapAndResetsWhenBusyOrLive() {
        let delays = (0..<6).map { AidenForeignRunObserver.probeDelay(afterIdleProbes: $0) }
        XCTAssertEqual(delays, [.seconds(5), .seconds(10), .seconds(20), .seconds(30), .seconds(30), .seconds(30)])
        XCTAssertEqual(AidenForeignRunObserver.probeDelay(afterIdleProbes: -3), .seconds(5))
    }

    func testAttachPromotesToLiveAfterSettleAndEndsQuietlyOnTerminalEvent() async throws {
        let observer = AidenForeignRunObserver()
        observer.settleSleep = { _ in }
        observer.reconnectSleep = { _ in }

        let started = try startedEvent(runId: "run-live")
        let delta = try textDeltaEvent(runId: "run-live", sequence: 2, text: "Hello from Mac")
        let ended = try endedEvent(runId: "run-live", sequence: 3, state: "done")

        var wentLiveRunId: String?
        var publishedTexts: [String] = []
        var reconcileCount = 0
        var endedStates: [AidenRemoteRunEndState?] = []
        var finishedCalls = 0
        var streamContinuation: AsyncThrowingStream<AidenRemoteRunEvent, Error>.Continuation?

        let host = makeHost(
            openEventStream: { _, _ in
                AsyncThrowingStream { continuation in
                    streamContinuation = continuation
                    continuation.yield(started)
                }
            },
            reconcileChat: { _ in
                reconcileCount += 1
                return true
            },
            onGoLive: { projection, _ in
                wentLiveRunId = projection.runId
            },
            onPublishUpdate: { projection, _, _ in
                publishedTexts.append(projection.liveText)
            },
            onEndedQuietlyLive: { endState, _ in
                endedStates.append(endState)
            },
            onObservationFinished: {
                finishedCalls += 1
            }
        )

        let task = try XCTUnwrap(observer.startObservation(context: sampleContext, reason: .load, host: host))
        let deadline = ContinuousClock.now + .seconds(5)
        while !observer.isLive, ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(5))
        }
        XCTAssertTrue(observer.isLive)
        XCTAssertEqual(wentLiveRunId, "run-live")
        XCTAssertEqual(observer.shownLiveCount, 1)
        XCTAssertEqual(observer.accountedRunId, "run-live")

        streamContinuation?.yield(delta)
        streamContinuation?.yield(ended)
        streamContinuation?.finish()
        await task.value

        XCTAssertFalse(observer.isLive)
        XCTAssertFalse(observer.isLookingForRun)
        XCTAssertNil(observer.projection)
        XCTAssertEqual(publishedTexts.last, "Hello from Mac")
        XCTAssertEqual(reconcileCount, 1)
        XCTAssertEqual(endedStates, [.done])
        XCTAssertEqual(finishedCalls, 1)
    }

    func testAnnouncedTurnRetriesOnceOn404ThenReconcilesChat() async throws {
        let observer = AidenForeignRunObserver()
        observer.announcedRunRetrySleep = { _ in }
        observer.reconnectSleep = { _ in }
        let notFound = try serverError(404, code: "run_gone")

        var openCount = 0
        var reconcileCount = 0
        let host = makeHost(
            openEventStream: { _, _ in
                openCount += 1
                return AsyncThrowingStream { continuation in
                    continuation.finish(throwing: notFound)
                }
            },
            reconcileChat: { _ in
                reconcileCount += 1
                return true
            }
        )

        let task = try XCTUnwrap(observer.startObservation(context: sampleContext, reason: .announcedTurn, host: host))
        await task.value

        XCTAssertEqual(openCount, 2, "Announced turn should retry 404 exactly once")
        XCTAssertEqual(reconcileCount, 1, "Unobservable announced run should still reconcile chat")
        XCTAssertFalse(observer.isLookingForRun)
    }

    func testEndedBeforeAttachSkipsLiveAndReconcilesOnlyForNewRun() async throws {
        let observer = AidenForeignRunObserver()
        // Keep settleSleep pending so the replay ends before settling.
        observer.settleSleep = { _ in try await Task.sleep(for: .seconds(60)) }

        let started = try startedEvent(runId: "run-old")
        let ended = try endedEvent(runId: "run-old", sequence: 2, state: "done")

        var wentLive = false
        var reconcileCount = 0
        let host = makeHost(
            openEventStream: { _, _ in
                AsyncThrowingStream { continuation in
                    continuation.yield(started)
                    continuation.yield(ended)
                    continuation.finish()
                }
            },
            reconcileChat: { _ in
                reconcileCount += 1
                return true
            },
            onGoLive: { _, _ in wentLive = true }
        )

        let first = try XCTUnwrap(observer.startObservation(context: sampleContext, reason: .load, host: host))
        await first.value

        XCTAssertFalse(wentLive)
        XCTAssertEqual(reconcileCount, 1)
        XCTAssertEqual(observer.accountedRunId, "run-old")

        // Seeing the same accounted run again does not trigger another reconcile.
        let second = try XCTUnwrap(observer.startObservation(context: sampleContext, reason: .load, host: host))
        await second.value

        XCTAssertEqual(reconcileCount, 1)
    }

    func testStopProbeCancelsUnsettledProbeLookupAndPreservesAnnouncedTurnPrecedence() async throws {
        let observer = AidenForeignRunObserver()
        observer.queueAnnouncedTurn(reason: .firstRosterTurn)
        observer.queueAnnouncedTurn(reason: .announcedTurn)
        observer.queueAnnouncedTurn(reason: .firstRosterTurn)
        XCTAssertEqual(observer.consumeQueuedAnnouncedTurn(), .announcedTurn)
        XCTAssertNil(observer.consumeQueuedAnnouncedTurn())

        var streamContinuation: AsyncThrowingStream<AidenRemoteRunEvent, Error>.Continuation?
        let host = makeHost(
            openEventStream: { _, _ in
                AsyncThrowingStream { continuation in
                    streamContinuation = continuation
                }
            }
        )
        let attach = try XCTUnwrap(observer.startObservation(context: sampleContext, reason: .probe, host: host))
        XCTAssertTrue(observer.isLookingForRun)
        XCTAssertTrue(observer.lookupIsProbes)

        observer.stopProbe(hasActiveStream: false, onClearLiveOutputAndPrompts: {})
        XCTAssertFalse(observer.isLookingForRun)
        streamContinuation?.finish()
        await attach.value
    }

    private func settle(_ what: String, _ condition: () -> Bool) async throws {
        let deadline = ContinuousClock.now + .seconds(30)
        while !condition() {
            guard ContinuousClock.now < deadline else { return XCTFail("Timed out waiting for \(what)") }
            try await Task.sleep(for: .milliseconds(5))
        }
    }

    /// Plays one whole run: shown live, then ended.
    private func playRun(_ runId: String) throws -> AsyncThrowingStream<AidenRemoteRunEvent, Error> {
        let events = [
            try startedEvent(runId: runId),
            try textDeltaEvent(runId: runId, sequence: 2, text: "Hi"),
            try endedEvent(runId: runId, sequence: 3),
        ]
        return AsyncThrowingStream { continuation in
            Task {
                continuation.yield(events[0])
                try? await Task.sleep(for: .milliseconds(150))
                for event in events.dropFirst() { continuation.yield(event) }
                continuation.finish()
            }
        }
    }

    /// Six reads, then the reply stays as it is: it's the only copy the phone has.
    func testRecoveryGivesUpAfterItsReadsAndKeepsTheReplyOnScreen() async throws {
        let observer = AidenForeignRunObserver()
        observer.settleSleep = { _ in }
        observer.reconcileSleep = { _ in }
        var reads = 0, cleared = 0
        let host = makeHost(
            openEventStream: { _, _ in try self.playRun("run-1") },
            reconcileChat: { _ in reads += 1; return false },
            onClearLiveOutput: { cleared += 1 },
            onClearLiveOutputAndPrompts: { cleared += 1 }
        )
        await observer.startObservation(context: sampleContext, reason: .load, host: host)?.value
        XCTAssertEqual(observer.shownLiveCount, 1)
        try await settle("the recovery to end") { observer.reconcileTask == nil }
        XCTAssertEqual(reads, 1 + AidenForeignRunObserver.maxReconcileAttempts)
        XCTAssertEqual(cleared, 0)
        XCTAssertEqual(observer.phase, .idle)
    }

    func testStoppingObservationDropsAReplyStillWaitingForItsTranscript() async throws {
        let observer = AidenForeignRunObserver()
        observer.settleSleep = { _ in }
        observer.reconcileSleep = { _ in try await Task.sleep(for: .seconds(60)) }
        var cleared = 0
        let host = makeHost(
            openEventStream: { _, _ in try self.playRun("run-1") },
            reconcileChat: { _ in false }
        )
        await observer.startObservation(context: sampleContext, reason: .load, host: host)?.value
        XCTAssertNotNil(observer.reconcileTask)
        observer.stopProbe(hasActiveStream: false) { cleared += 1 }
        XCTAssertNotNil(observer.reconcileTask, "Leaving the foreground keeps the recovery")
        XCTAssertEqual(cleared, 0)
        observer.stopObservation(hasActiveStream: false) { cleared += 1 }
        XCTAssertNil(observer.reconcileTask)
        XCTAssertEqual(cleared, 1)
    }

    /// A live run is followed on from where it was, whatever broke the attach.
    func testALiveRunInterruptedByASendResumesFromItsLastEvent() async throws {
        let observer = AidenForeignRunObserver()
        observer.settleSleep = { _ in }
        observer.reconnectSleep = { _ in }
        var isStarting = false
        var resumedFrom: [Int?] = []
        var continuation: AsyncThrowingStream<AidenRemoteRunEvent, Error>.Continuation?
        let started = try startedEvent(runId: "run-1")
        let host = makeHost(
            isStarting: { isStarting },
            openEventStream: { _, projection in
                resumedFrom.append(projection?.lastSequence)
                return AsyncThrowingStream { next in
                    continuation = next
                    if projection == nil { next.yield(started) }
                }
            }
        )
        let first = observer.startObservation(context: sampleContext, reason: .load, host: host)
        try await settle("the run to go live") { observer.isLive }
        isStarting = true
        continuation?.yield(try textDeltaEvent(runId: "run-1", sequence: 2, text: "missed"))
        await first?.value
        XCTAssertFalse(observer.isLookingForRun)
        XCTAssertTrue(observer.isLive)
        XCTAssertEqual(observer.phase, .live(generation: observer.generation, runId: "run-1"))

        isStarting = false
        let second = observer.startObservation(context: sampleContext, reason: .load, host: host)
        try await settle("the second attach") { resumedFrom.count == 2 }
        XCTAssertEqual(resumedFrom, [nil, 1])
        continuation?.yield(try textDeltaEvent(runId: "run-1", sequence: 2, text: "caught up"))
        try await settle("the missed text") { observer.projection?.liveText == "caught up" }
        XCTAssertEqual(observer.shownLiveCount, 1)
        continuation?.yield(try endedEvent(runId: "run-1", sequence: 3))
        await second?.value
        XCTAssertEqual(observer.phase, .idle)
    }

    /// This phone's own reply ends a recovery. A later run still gets one.
    func testARecoveryAnOwnReplyEndedLeavesRoomForTheNextOne() async throws {
        let observer = AidenForeignRunObserver()
        observer.settleSleep = { _ in }
        var hasActiveStream = false
        observer.reconcileSleep = { _ in }
        var runs = ["run-1", "run-2"], reads = 0
        let quick = try [startedEvent(runId: "run-2"), endedEvent(runId: "run-2", sequence: 2)]
        let host = makeHost(
            hasActiveStream: { hasActiveStream },
            openEventStream: { _, _ in
                let run = runs.removeFirst()
                if run == "run-1" { return try self.playRun(run) }
                return AsyncThrowingStream { next in quick.forEach { next.yield($0) }; next.finish() }
            },
            reconcileChat: { _ in
                reads += 1
                return reads > 2
            },
            onEndedQuietlyLive: { _, _ in hasActiveStream = true }
        )
        await observer.startObservation(context: sampleContext, reason: .load, host: host)?.value
        try await Task.sleep(for: .milliseconds(100))
        XCTAssertEqual(reads, 1, "Nothing is read over this phone's own reply")

        hasActiveStream = false
        observer.settleSleep = { _ in try await Task.sleep(for: .seconds(60)) }
        await observer.startObservation(context: sampleContext, reason: .announcedTurn, host: host)?.value
        XCTAssertEqual(reads, 2)
        try await settle("the second run's answer") { reads == 3 }
        try await settle("the recovery to end") { observer.reconcileTask == nil }
    }

    /// A send that fails puts the chat back as it was, with a reply on screen
    /// that still waits for its transcript.
    func testAFailedSendLeavesTheKeptReplysRecoveryGoing() async throws {
        let observer = AidenForeignRunObserver()
        observer.settleSleep = { _ in }
        var isStarting = false
        observer.reconcileSleep = { _ in try await Task.sleep(for: .milliseconds(20)) }
        var reads = 0, cleared = 0
        let host = makeHost(
            isStarting: { isStarting },
            openEventStream: { _, _ in try self.playRun("run-1") },
            reconcileChat: { _ in
                reads += 1
                return reads > 1
            },
            onEndedQuietlyLive: { _, _ in isStarting = true },
            onClearLiveOutput: { cleared += 1 }
        )
        await observer.startObservation(context: sampleContext, reason: .load, host: host)?.value
        try await Task.sleep(for: .milliseconds(300))
        XCTAssertEqual(reads, 1, "Nothing is read while a send starts")
        isStarting = false
        try await settle("the reply to move into the transcript") { cleared == 1 }
        XCTAssertEqual(reads, 2)
    }

    /// A run found as a send was starting hadn't settled, so nothing of it was
    /// shown. The next look at it starts over rather than waiting for good.
    func testARunFoundDuringAFailedSendStillGoesLive() async throws {
        let observer = AidenForeignRunObserver()
        observer.reconnectSleep = { _ in }
        observer.settleSleep = { _ in }
        var isStarting = false
        var continuation: AsyncThrowingStream<AidenRemoteRunEvent, Error>.Continuation?
        let started = try startedEvent(runId: "run-1")
        let host = makeHost(
            isStarting: { isStarting },
            openEventStream: { _, _ in AsyncThrowingStream { next in continuation = next; next.yield(started) } }
        )
        observer.settleSleep = { _ in try await Task.sleep(for: .milliseconds(200)) }
        let first = observer.startObservation(context: sampleContext, reason: .load, host: host)
        try await settle("the run to be found") { observer.projection != nil }
        isStarting = true
        continuation?.yield(try textDeltaEvent(runId: "run-1", sequence: 2, text: "Hi"))
        await first?.value
        try await Task.sleep(for: .milliseconds(400))
        XCTAssertFalse(observer.isLive)

        isStarting = false
        let second = observer.startObservation(context: sampleContext, reason: .announcedTurn, host: host)
        try await settle("the run to go live") { observer.isLive }
        continuation?.yield(try endedEvent(runId: "run-1", sequence: 3))
        await second?.value
    }
}

final class AidenForeignRunMachineTests: XCTestCase {
    private typealias Machine = AidenForeignRunMachine

    private let run = AidenForeignRunProjection(runId: "run-1")

    override func setUp() {
        super.setUp()
        _ = AidenMachineTrace.take(from: Machine.self)
    }

    private func machine(after events: Machine.Event...) -> Machine {
        var machine = Machine()
        events.forEach { _ = machine.handle($0) }
        return machine
    }

    private func states() -> [(name: String, machine: Machine)] {
        [
            ("idle", Machine()),
            ("looking", machine(after: .lookupStarted)),
            ("settling", machine(after: .lookupStarted, .found(1, runId: "run-1"))),
            ("live", machine(after: .lookupStarted, .found(1, runId: "run-1"), .settled(1))),
        ]
    }

    private func endedRun() throws -> AidenForeignRunProjection {
        var ended = run
        let json = #"{"protocolVersion":1,"streamId":"run-1","sequence":1,"timestamp":"2026-10-05T10:00:00Z","type":"run.ended","terminal":true,"payload":{"runId":"run-1","chatId":"chat-1","state":"done"}}"#
        _ = ended.apply(try AidenRemoteJSONDecoder.decode(AidenRemoteRunEvent.self, from: Data(json.utf8)))
        return ended
    }

    func testAnotherLookupsResultChangesNothingInAnyState() {
        for (name, start) in states() {
            for event in [Machine.Event.found(99, runId: "x"), .updated(99, run), .settled(99), .setAside(99), .lookupReturned(99), .ended(99)] {
                var machine = start
                XCTAssertEqual(machine.handle(event), [], name)
                XCTAssertEqual(machine, start, name)
            }
        }
        XCTAssertEqual(AidenMachineTrace.take(from: Machine.self), [])
    }

    func testWhatAStateCannotTakeIsRecordedAndChangesNothing() {
        let refused: [String: [Machine.Event]] = [
            "idle": [.found(0, runId: "x"), .updated(0, run), .settled(0), .setAside(0)],
            "looking": [.lookupStarted, .updated(1, run), .settled(1), .setAside(1)],
            "settling": [.lookupStarted, .found(1, runId: "x")],
            "live": [.found(1, runId: "x"), .settled(1)],
        ]
        for (name, start) in states() {
            for event in refused[name]! {
                var machine = start
                XCTAssertEqual(machine.handle(event), [], name)
                XCTAssertEqual(machine, start, name)
                XCTAssertEqual(AidenMachineTrace.take(from: Machine.self).map(\.state), [name])
            }
        }
    }

    func testARunGoesLiveOnlyOnceItSettlesUnfinished() throws {
        var machine = machine(after: .lookupStarted)
        XCTAssertEqual(machine.handle(.found(1, runId: "run-1")), [.startSettling(1)])
        XCTAssertFalse(machine.isLive)
        XCTAssertEqual(machine.handle(.settled(1)), [.goLive(run)])
        XCTAssertTrue(machine.isLive)

        var replayed = self.machine(after: .lookupStarted, .found(1, runId: "run-1"), .updated(1, try endedRun()))
        XCTAssertEqual(replayed.handle(.settled(1)), [])
        XCTAssertFalse(replayed.isLive)
    }

    func testEndingLeavesNothingInAnyStateAndOutdatesWhatIsWaiting() {
        for (name, start) in states() {
            var machine = start
            XCTAssertEqual(machine.handle(.ended(start.generation)), [.cancelSettling], name)
            XCTAssertEqual(machine.state, .idle, name)
            XCTAssertEqual(machine.generation, start.generation + 1, name)
        }
    }

    func testSettingAReplayAsideKeepsALiveRun() {
        var settling = states()[2].machine, live = states()[3].machine
        XCTAssertEqual(settling.handle(.setAside(1)), [.cancelSettling])
        XCTAssertEqual(settling.state, .looking)
        XCTAssertEqual(live.handle(.setAside(1)), [])
        XCTAssertTrue(live.isLive)
    }

    func testALiveRunOutlivesItsLookupForTheNextOne() {
        var machine = states()[3].machine
        _ = machine.handle(.lookupReturned(1))
        XCTAssertEqual(machine.projection, run)
        _ = machine.handle(.lookupStarted)
        XCTAssertEqual(machine.state, .live(run))
        XCTAssertEqual(machine.generation, 2)
        XCTAssertEqual(machine.handle(.updated(1, run)), [])
    }

    func testARunStillSettlingGoesWithItsLookup() {
        var machine = states()[2].machine
        XCTAssertEqual(machine.handle(.lookupReturned(1)), [.cancelSettling])
        XCTAssertEqual(machine.state, .idle)
    }

    func testAnAnswerWithNoRunLeftToHearItIsNoFault() {
        for (name, start) in states() {
            var machine = start
            _ = machine.handle(.answeredLocally("ap-1"))
            XCTAssertEqual(machine.projection == nil, start.projection == nil, name)
            _ = machine.handle(.answerUnconfirmed("ap-1"))
            XCTAssertEqual(machine, start, name)
        }
        XCTAssertEqual(AidenMachineTrace.take(from: Machine.self), [])
    }
}
