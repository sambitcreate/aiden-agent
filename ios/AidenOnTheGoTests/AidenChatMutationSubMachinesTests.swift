import Foundation
import XCTest
@testable import AidenOnTheGo

@MainActor
final class AidenChatMutationSubMachinesTests: XCTestCase {
    private let contextA = AidenRemoteRequestContext(
        instanceId: "inst-1",
        deviceId: "dev-1",
        generation: 1,
        hostGeneration: 1,
        scope: .owner
    )

    private let contextB = AidenRemoteRequestContext(
        instanceId: "inst-1",
        deviceId: "dev-2",
        generation: 2,
        hostGeneration: 2,
        scope: .owner
    )

    private func serverError(_ status: Int, code: String) throws -> AidenRemoteClientError {
        let body = try AidenRemoteJSONDecoder.decode(
            AidenRemoteErrorEnvelope.Body.self,
            from: Data(#"{"code":"\#(code)","message":"Refused.","requestId":"req-1","retryable":false}"#.utf8)
        )
        return .server(statusCode: status, body: body)
    }

    private func sampleChat(workspaceId: String = "ws-new", revision: String = "rev-2") -> AidenChat {
        AidenChat(
            id: "chat-1",
            workspaceId: workspaceId,
            title: "New chat",
            providerId: nil,
            modelId: nil,
            messages: [],
            createdAt: Date(timeIntervalSince1970: 1_000),
            updatedAt: Date(timeIntervalSince1970: 1_000),
            revision: revision
        )
    }

    // MARK: - Worktree Setup Sub-Machine

    func testWorktreeSetupKeyReuseAndDefinitiveSpending() throws {
        let machine = AidenWorktreeSetupMachine()
        let firstKey = UUID()
        let secondKey = UUID()

        let attempt1 = machine.begin(for: "Build feature", makeKey: { firstKey })
        XCTAssertEqual(attempt1.idempotencyKey, firstKey)
        XCTAssertTrue(machine.isSettingUp)

        // Ambiguous transport error retains key for identical text retry.
        machine.recordFailure(URLError(.timedOut))
        machine.endPhase()
        XCTAssertFalse(machine.isSettingUp)
        XCTAssertEqual(machine.retainedAttempt?.idempotencyKey, firstKey)

        let retry = machine.begin(for: "Build feature", makeKey: { secondKey })
        XCTAssertEqual(retry.idempotencyKey, firstKey)

        // 409 idempotency_in_flight also retains key.
        machine.recordFailure(try serverError(409, code: "idempotency_in_flight"))
        machine.endPhase()
        XCTAssertEqual(machine.retainedAttempt?.idempotencyKey, firstKey)

        // Definitive server refusal spends the key.
        machine.recordFailure(try serverError(409, code: "revision_conflict"))
        XCTAssertNil(machine.retainedAttempt)

        let fresh = machine.begin(for: "Build feature", makeKey: { secondKey })
        XCTAssertEqual(fresh.idempotencyKey, secondKey)
    }

    func testWorktreeSetupCancelAfterFinishGuardAdoptsWorktreeThenThrowsCancellation() async throws {
        let machine = AidenWorktreeSetupMachine()
        let movedChat = sampleChat(workspaceId: "ws-worktree", revision: "rev-wt")
        let movedResult = AidenChatNewWorktree(chat: movedChat, branch: "aiden/build-feature")

        var adoptedWorkspaceId: String?

        // Simulate Cancel pressed right as the Mac returns its moved worktree,
        // after `setup` already finished (so `setup.isCancelled` is false).
        do {
            _ = try await machine.execute(
                text: "Build feature",
                operation: { _ in movedResult },
                onMoved: { moved in
                    // Press cancel while adopting the already-finished result.
                    machine.cancel()
                    XCTAssertTrue(machine.isCanceled)
                    adoptedWorkspaceId = moved.chat.workspaceId
                    return true
                }
            )
            XCTFail("Expected CancellationError from cancel-after-finish guard")
        } catch is CancellationError {
            XCTAssertEqual(adoptedWorkspaceId, "ws-worktree", "Worktree must still be adopted")
            XCTAssertFalse(machine.isSettingUp)
            XCTAssertNil(machine.retainedAttempt, "Moved worktree spends the attempt key")
        }
    }

    // MARK: - Fork & Continue-in-New-Chat Sub-Machines

    func testForkAttemptRetainsKeyOnAmbiguousFailureAndClearsOnSuccessOrRefusal() throws {
        var machine = AidenChatForkAttemptMachine()
        let request = AidenChatForkAttempt.Request(
            chatId: "chat-1",
            revision: "rev-1",
            messageId: "msg-2",
            position: .after,
            summaryFocus: nil
        )
        let key1 = UUID()
        let key2 = UUID()

        let first = machine.begin(context: contextA, request: request, makeKey: { key1 })
        XCTAssertEqual(first.idempotencyKey, key1)

        // Cancellation and transport errors keep the key.
        machine.recordFailure(CancellationError(), for: first)
        XCTAssertEqual(machine.retained?.idempotencyKey, key1)

        machine.recordFailure(URLError(.networkConnectionLost), for: first)
        XCTAssertEqual(machine.retained?.idempotencyKey, key1)

        // 409 idempotency_in_flight keeps the key.
        machine.recordFailure(try serverError(409, code: "idempotency_in_flight"), for: first)
        XCTAssertEqual(machine.retained?.idempotencyKey, key1)

        // Re-attempt with same context + request reuses key1.
        let retry = machine.begin(context: contextA, request: request, makeKey: { key2 })
        XCTAssertEqual(retry.idempotencyKey, key1)

        // Different context mints a new key.
        let otherContext = machine.begin(context: contextB, request: request, makeKey: { key2 })
        XCTAssertEqual(otherContext.idempotencyKey, key2)

        // Definitive server refusal clears retained key.
        machine.recordFailure(try serverError(409, code: "revision_conflict"), for: otherContext)
        XCTAssertNil(machine.retained)

        // Success clears retained key.
        let third = machine.begin(context: contextA, request: request, makeKey: { key1 })
        machine.recordSuccess(third)
        XCTAssertNil(machine.retained)
    }

    func testContinueInNewChatAttemptRetainsKeyOnAmbiguousFailureAndClearsOnDefinitiveRefusal() throws {
        var machine = AidenContinueInNewChatAttemptMachine()
        let key1 = UUID()
        let key2 = UUID()

        let first = machine.begin(
            context: contextA,
            chatId: "chat-1",
            revision: "rev-1",
            workspaceId: "ws-2",
            makeKey: { key1 }
        )
        XCTAssertEqual(first.idempotencyKey, key1)

        machine.recordFailure(URLError(.timedOut), for: first)
        XCTAssertEqual(machine.retained?.idempotencyKey, key1)

        let sameTarget = machine.begin(
            context: contextA,
            chatId: "chat-1",
            revision: "rev-1",
            workspaceId: "ws-2",
            makeKey: { key2 }
        )
        XCTAssertEqual(sameTarget.idempotencyKey, key1)

        // Different destination workspace mints a fresh key.
        let differentTarget = machine.begin(
            context: contextA,
            chatId: "chat-1",
            revision: "rev-1",
            workspaceId: "ws-3",
            makeKey: { key2 }
        )
        XCTAssertEqual(differentTarget.idempotencyKey, key2)

        machine.recordFailure(try serverError(404, code: "not_found"), for: differentTarget)
        XCTAssertNil(machine.retained)
    }

    // MARK: - Approval & Question Snapshot Generation Fences

    func testApprovalSnapshotFenceCoalescesIdenticalFallbackAndRejectsStaleGenerations() {
        var fence = AidenApprovalSnapshotFence()

        let first = fence.begin(
            streamID: "stream-1",
            context: contextA,
            pendingApproval: nil,
            streamState: .running,
            isFallback: false,
            isInFlightContextLive: false
        )
        XCTAssertNotNil(first)
        XCTAssertEqual(first?.generation, 1)

        // Fallback read with identical stream/live context/approval/state coalesces.
        let coalesced = fence.begin(
            streamID: "stream-1",
            context: contextA,
            pendingApproval: nil,
            streamState: .running,
            isFallback: true,
            isInFlightContextLive: true
        )
        XCTAssertNil(coalesced)

        // Non-fallback read advances generation and supersedes `first`.
        let second = fence.begin(
            streamID: "stream-1",
            context: contextA,
            pendingApproval: nil,
            streamState: .running,
            isFallback: false,
            isInFlightContextLive: true
        )
        XCTAssertEqual(second?.generation, 2)

        XCTAssertFalse(fence.accepts(
            first!,
            activeStreamID: "stream-1",
            pendingApproval: nil,
            streamState: .running,
            isRemoved: false,
            isContextLive: true
        ))
        XCTAssertTrue(fence.accepts(
            second!,
            activeStreamID: "stream-1",
            pendingApproval: nil,
            streamState: .running,
            isRemoved: false,
            isContextLive: true
        ))

        // Finishing `first` must not clear `second`'s in-flight token.
        fence.finish(first!)
        XCTAssertEqual(fence.inFlight, second)

        // State mutation, stream change, removal, or dead context rejects `second`.
        XCTAssertFalse(fence.accepts(
            second!,
            activeStreamID: "stream-1",
            pendingApproval: nil,
            streamState: .done,
            isRemoved: false,
            isContextLive: true
        ))
        XCTAssertFalse(fence.accepts(
            second!,
            activeStreamID: "stream-2",
            pendingApproval: nil,
            streamState: .running,
            isRemoved: false,
            isContextLive: true
        ))
        XCTAssertFalse(fence.accepts(
            second!,
            activeStreamID: "stream-1",
            pendingApproval: nil,
            streamState: .running,
            isRemoved: true,
            isContextLive: true
        ))

        fence.finish(second!)
        XCTAssertNil(fence.inFlight)
    }

    func testQuestionSnapshotFenceAdvancesMonotonicallyAndRejectsSupersededReads() {
        var fence = AidenQuestionSnapshotFence()
        let q1 = AidenPendingQuestion(id: "q-1", questions: [], expiresAt: .distantFuture, canRespond: true)

        let first = fence.begin(streamID: "stream-1", pendingQuestion: nil, streamState: .waitingForApproval)
        let second = fence.begin(streamID: "stream-1", pendingQuestion: nil, streamState: .waitingForApproval)
        XCTAssertEqual(first.generation, 1)
        XCTAssertEqual(second.generation, 2)

        XCTAssertFalse(fence.accepts(
            first,
            activeStreamID: "stream-1",
            pendingQuestion: nil,
            streamState: .waitingForApproval,
            isContextLive: true
        ))
        XCTAssertTrue(fence.accepts(
            second,
            activeStreamID: "stream-1",
            pendingQuestion: nil,
            streamState: .waitingForApproval,
            isContextLive: true
        ))
        XCTAssertFalse(fence.accepts(
            second,
            activeStreamID: "stream-1",
            pendingQuestion: q1,
            streamState: .waitingForApproval,
            isContextLive: true
        ))
        XCTAssertFalse(fence.accepts(
            second,
            activeStreamID: "stream-1",
            pendingQuestion: nil,
            streamState: .waitingForApproval,
            isContextLive: false
        ))
    }
}

final class AidenApprovalCardMachineTests: XCTestCase {
    private typealias Machine = AidenApprovalCardMachine

    private let first = approval("ap-1")
    private let second = approval("ap-2")
    private let allow = AidenApprovalCardButton(label: "Allow once", decision: .allow, scope: nil, answered: "Allowed once")
    private let deny = AidenApprovalCardButton(label: "Deny", decision: .deny, scope: nil, answered: "Denied")

    private static func approval(_ id: String) -> AidenPendingApproval {
        AidenPendingApproval(
            id: id, summary: "Run the tests?", expiresAt: .distantFuture, kind: .action,
            canRespond: true, hasRequiredWriteCapability: true, hostCanAllow: true, canAllow: true
        )
    }

    private func machine(after events: Machine.Event...) -> Machine {
        var machine = Machine()
        events.forEach { machine.handle($0) }
        return machine
    }

    private func states() -> [(name: String, machine: Machine)] {
        [
            ("empty", machine()),
            ("waiting", machine(after: .shown(first))),
            ("answered", machine(after: .shown(first), .taken, .answered(allow))),
        ]
    }

    func testACardReplacesWhateverStoodThere() {
        for (name, start) in states() {
            var machine = start
            machine.handle(.shown(second))
            XCTAssertEqual(machine.approval, second, name)
            XCTAssertNil(machine.answeredButton, name)
        }
    }

    func testTakingACardLeavesAnAnsweredLineAlone() {
        for (name, start) in states() {
            var machine = start
            machine.handle(.taken)
            XCTAssertNil(machine.approval, name)
            XCTAssertEqual(machine.answeredButton, name == "answered" ? allow : nil, name)
        }
    }

    func testAnUnconfirmedAnswerOrAnotherRunTakesOnlyTheLine() {
        for (name, start) in states() {
            for event in [Machine.Event.answerUnconfirmed, .runChanged] {
                var machine = start
                machine.handle(event)
                XCTAssertNil(machine.answeredButton, name)
                XCTAssertEqual(machine.approval, start.approval, name)
            }
        }
    }

    func testTheLatestAnswerIsTheOneShown() {
        XCTAssertEqual(machine(after: .answered(allow)).state, .answered(allow))
        XCTAssertEqual(machine(after: .answered(allow), .answered(deny)).state, .answered(deny))
    }

    func testAnAnswerNeverShowsOverOrAfterTheNextCard() {
        XCTAssertEqual(machine(after: .shown(first), .shown(second), .answered(allow)).state, .waiting(second))
        XCTAssertEqual(machine(after: .shown(second), .answered(allow), .taken).state, .empty)
    }
}

final class AidenOwnedStreamMachineTests: XCTestCase {
    private typealias Machine = AidenOwnedStreamMachine

    private let reader = UUID()
    private let left = AidenOwnedStreamMachine.LeftBehindWork.reconciliation(streamID: "s1")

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
            ("none", Machine()),
            ("idle", machine(after: .streamChanged("s1"))),
            ("reading", machine(after: .streamChanged("s1"), .readerStarted(reader))),
            ("waiting", machine(after: .streamChanged("s1"), .readerStarted(reader), .networkLost(reader))),
            ("left behind", machine(after: .streamChanged("s1"), .readerStarted(reader), .leftBehind(left))),
        ]
    }

    func testAnotherReaderOrRunChangesNothingInAnyState() {
        let other = UUID()
        for (name, start) in states() {
            for event in [Machine.Event.readerReturned(other), .networkLost(other), .networkReturned(other),
                          .eventsMissed(streamID: "s2"), .leftBehind(.reconciliation(streamID: "s2"))] {
                var machine = start
                XCTAssertEqual(machine.handle(event), [], name)
                XCTAssertEqual(machine, start, name)
            }
        }
        XCTAssertEqual(AidenMachineTrace.take(from: Machine.self), [])
    }

    func testAReaderThatStoppedCannotSpeakForItsRun() {
        for (name, start) in states() where !["reading", "waiting"].contains(name) {
            for event in [Machine.Event.readerReturned(reader), .networkLost(reader), .networkReturned(reader)] {
                var machine = start
                XCTAssertEqual(machine.handle(event), [], name)
                XCTAssertEqual(machine, start, name)
            }
        }
    }

    func testWhatAStateCannotTakeIsRecordedAndChangesNothing() {
        for (name, event) in [("none", Machine.Event.readerStarted(reader)), ("reading", .networkReturned(reader))] {
            let start = states().first { $0.name == name }!.machine
            var machine = start
            XCTAssertEqual(machine.handle(event), [], name)
            XCTAssertEqual(machine, start, name)
            XCTAssertEqual(AidenMachineTrace.take(from: Machine.self).count, 1, name)
        }
    }

    func testNothingOutlivesTheRunItBelongsTo() {
        for (name, start) in states() {
            for next in ["s2", nil] {
                var machine = start
                _ = machine.handle(.eventsMissed(streamID: "s1"))
                _ = machine.handle(.streamChanged(next))
                XCTAssertEqual(machine.state, next.map { .owned($0, missedEvents: false, .idle) } ?? .none, name)
                XCTAssertEqual(machine.handle(.viewReturned), [], name)
            }
        }
    }

    func testNamingTheSameRunAgainKeepsWhatIsKnownOfIt() {
        for (name, start) in states() where name != "none" {
            var machine = start
            _ = machine.handle(.eventsMissed(streamID: "s1"))
            let before = machine
            _ = machine.handle(.streamChanged("s1"))
            XCTAssertEqual(machine, before, name)
            XCTAssertTrue(machine.missedEvents(of: "s1"), name)
            _ = machine.handle(.readerStarted(UUID()))
            XCTAssertTrue(machine.missedEvents(of: "s1"), name)
        }
    }

    func testAReaderWaitsForTheNetworkAndReadsOn() {
        var machine = states()[2].machine
        XCTAssertEqual(machine.handle(.networkLost(reader)), [.showNetworkLost])
        XCTAssertTrue(machine.isWaitingForNetwork)
        XCTAssertEqual(machine.handle(.networkReturned(reader)), [])
        XCTAssertEqual(machine, states()[2].machine)

        _ = machine.handle(.networkLost(reader))
        _ = machine.handle(.readerStarted(UUID()))
        XCTAssertFalse(machine.isWaitingForNetwork)
        XCTAssertEqual(machine.handle(.networkLost(reader)), [], "The reader it replaced")
    }

    func testLeftBehindWorkIsPickedUpOnce() {
        var machine = states()[4].machine
        _ = machine.handle(.readerReturned(reader))
        XCTAssertEqual(machine.handle(.viewReturned), [.resume(left)])
        XCTAssertEqual(machine.handle(.viewReturned), [])
        XCTAssertEqual(machine, states()[1].machine)
    }
}

final class AidenAttachmentStagingMachineTests: XCTestCase {
    private typealias Machine = AidenAttachmentStagingMachine

    private let pick = UUID()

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
            ("preparing", machine(after: .picked(pick))),
            ("uploading", machine(after: .picked(pick), .uploadStarted(pick))),
            ("ended", machine(after: .picked(pick), .workEnded(pick))),
        ]
    }

    func testAnotherPickChangesNothingInAnyState() {
        let other = UUID()
        for (name, start) in states() {
            for event in [Machine.Event.uploadStarted(other), .workEnded(other), .pickEnded(other)] {
                var machine = start
                XCTAssertEqual(machine.handle(event), [], name)
                XCTAssertEqual(machine, start, name)
            }
        }
        XCTAssertEqual(AidenMachineTrace.take(from: Machine.self), [])
    }

    func testWhatAStateCannotTakeIsRecordedAndChangesNothing() {
        for (name, event) in [
            ("preparing", Machine.Event.picked(UUID())), ("preparing", .pickEnded(pick)),
            ("uploading", .picked(UUID())), ("uploading", .pickEnded(pick)),
            ("ended", .picked(UUID())), ("ended", .uploadStarted(pick)), ("ended", .workEnded(pick)),
        ] {
            let start = states().first { $0.name == name }!.machine
            var machine = start
            XCTAssertEqual(machine.handle(event), [], name)
            XCTAssertEqual(machine, start, name)
            XCTAssertEqual(AidenMachineTrace.take(from: Machine.self).count, 1, name)
        }
    }

    func testAPickRunsToItsEnd() {
        var machine = Machine()
        XCTAssertEqual(machine.handle(.picked(pick)), [])
        XCTAssertTrue(machine.isPreparing)
        XCTAssertFalse(machine.isUploading)
        for _ in 1 ... 2 {
            XCTAssertEqual(machine.handle(.uploadStarted(pick)), [])
            XCTAssertEqual(machine.state, .uploading(pick))
        }
        XCTAssertEqual(machine.handle(.workEnded(pick)), [.clearCards, .clearProgress])
        XCTAssertTrue(machine.isPreparing)
        XCTAssertFalse(machine.isUploading)
        XCTAssertFalse(machine.isWorking(on: pick))
        XCTAssertEqual(machine.handle(.pickEnded(pick)), [])
        XCTAssertEqual(machine, Machine())
    }

    func testAStoppedPickKeepsItsUploadsAndCannotTouchTheNextOne() {
        for (name, start) in states() where ["preparing", "uploading"].contains(name) {
            var machine = start
            XCTAssertEqual(machine.handle(.stopped), [.cancelWork, .clearProgress], name)
            XCTAssertEqual(machine.state, .idle, name)
            XCTAssertTrue(machine.keepsUploads(of: pick), name)

            let next = UUID()
            _ = machine.handle(.picked(next))
            XCTAssertEqual(machine.handle(.uploadStarted(pick)), [], name)
            XCTAssertEqual(machine.handle(.workEnded(pick)), [], name)
            XCTAssertEqual(machine.handle(.pickEnded(pick)), [], name)
            XCTAssertEqual(machine.state, .preparing(next), name)
            XCTAssertFalse(machine.keepsUploads(of: pick), name)
        }
        for (name, start) in states() where ["idle", "ended"].contains(name) {
            var machine = start
            _ = machine.handle(.stopped)
            XCTAssertEqual(machine, Machine(), name)
        }
    }

    func testARemovedChatKeepsNoUploads() {
        for (name, start) in states() {
            var machine = start
            XCTAssertTrue(machine.handle(.removed).contains(.cancelWork), name)
            XCTAssertEqual(machine.state, .idle, name)
            XCTAssertFalse(machine.keepsUploads(of: pick), name)
        }
        let next = UUID()
        let stoppedFirst = machine(after: .picked(pick), .stopped, .picked(next), .removed)
        XCTAssertFalse(stoppedFirst.keepsUploads(of: pick))
        XCTAssertFalse(stoppedFirst.keepsUploads(of: next))
    }
}

final class AidenModelPickMachineTests: XCTestCase {
    private typealias Machine = AidenModelPickMachine

    private let key = UUID()

    override func setUp() {
        super.setUp()
        _ = AidenMachineTrace.take(from: Machine.self)
    }

    private func machine(after events: Machine.Event...) -> Machine {
        var machine = Machine()
        events.forEach { machine.handle($0) }
        return machine
    }

    private func states() -> [(name: String, machine: Machine)] {
        [
            ("derived", machine(after: .sendBuilt(key))),
            ("picked", machine(after: .picked, .sendBuilt(key))),
            ("restored", machine(after: .restored, .sendBuilt(key))),
            ("sent", machine(after: .picked, .sendBuilt(key), .delivered(key))),
        ]
    }

    func testAnotherSendsNewsChangesNothingInAnyState() {
        for (name, start) in states() {
            for event in [Machine.Event.delivered(UUID()), .sendRekeyed(UUID(), to: UUID())] {
                var machine = start
                machine.handle(event)
                XCTAssertEqual(machine, start, name)
            }
        }
        XCTAssertEqual(AidenMachineTrace.take(from: Machine.self), [])
    }

    func testWhatAStateCannotTakeIsRecordedAndChangesNothing() {
        for (name, event) in [
            ("picked", Machine.Event.restored), ("restored", .restored), ("sent", .restored),
            ("picked", .heldFromSend), ("restored", .heldFromSend),
        ] {
            let start = states().first { $0.name == name }!.machine
            var machine = start
            machine.handle(event)
            XCTAssertEqual(machine, start, name)
            XCTAssertEqual(AidenMachineTrace.take(from: Machine.self).count, 1, name)
        }
    }

    func testOnlyAPickTheMacHasntHeardIsUnsent() {
        XCTAssertEqual(states().map(\.machine.isPicked), [false, true, true, true])
        XCTAssertEqual(states().map(\.machine.isUnsent), [false, true, true, false])
        var delivered = states()[2].machine
        delivered.handle(.delivered(key))
        XCTAssertEqual(delivered.state, .sent)
        var derived = states()[0].machine
        derived.handle(.delivered(key))
        XCTAssertEqual(derived.state, .derived)
        derived.handle(.heldFromSend)
        XCTAssertEqual(derived.state, .unsent(restored: false))
        XCTAssertFalse(derived.isNewer(than: key, carryingNoPick: true))
    }

    func testAPickAfterTheSendIsNewerAndStaysNewerThroughItsRetries() {
        let fresh = UUID()
        for (name, start) in states() {
            var machine = start
            XCTAssertFalse(machine.isNewer(than: key, carryingNoPick: false), name)
            machine.handle(.picked)
            XCTAssertTrue(machine.isNewer(than: key, carryingNoPick: false), name)
            machine.handle(.sendRekeyed(key, to: fresh))
            machine.handle(.sendRetried(fresh))
            XCTAssertTrue(machine.isNewer(than: fresh, carryingNoPick: false), name)
            XCTAssertFalse(machine.isNewer(than: key, carryingNoPick: false), name)
        }
    }

    func testASendFromBeforeTheChatOpenedIsOlderThanAnyPickMadeHere() {
        XCTAssertFalse(machine(after: .sendRetried(key)).isNewer(than: key, carryingNoPick: true))
        XCTAssertTrue(machine(after: .picked, .sendRetried(key)).isNewer(than: key, carryingNoPick: false))
        let restored = machine(after: .restored, .sendRetried(key))
        XCTAssertTrue(restored.isNewer(than: key, carryingNoPick: true))
        XCTAssertFalse(restored.isNewer(than: key, carryingNoPick: false), "The send's own pick came back")
    }
}

final class AidenLaunchSendMachineTests: XCTestCase {
    private typealias Machine = AidenLaunchSendMachine

    private let ready = AidenLaunchSendMachine.Event.chatCanSend(draft: "Hello ", hasAttachments: false)

    func testTheWordsAreSentOnceAndOnlyAsTheyWere() {
        for (event, effects) in [
            (ready, [Machine.Effect.send]),
            (.chatCanSend(draft: "Hello you", hasAttachments: false), []),
            (.chatCanSend(draft: "", hasAttachments: false), []),
            (.chatCanSend(draft: "Hello", hasAttachments: true), []),
        ] {
            var machine = Machine()
            XCTAssertEqual(machine.handle(.queued("Hello")), [])
            XCTAssertEqual(machine.state, .waiting("Hello"))
            XCTAssertEqual(machine.handle(event), effects)
            XCTAssertEqual(machine.state, .spent)
            XCTAssertEqual(machine.handle(ready), [], "Nothing is left to send")
            XCTAssertEqual(machine.state, .spent)
        }
    }

    func testAChatHomeGaveNothingSendsNothing() {
        var machine = Machine()
        XCTAssertEqual(machine.handle(ready), [])
        XCTAssertEqual(machine.state, .none)
    }

    func testNewWordsReplaceTheOldInAnyState() {
        var machine = Machine()
        for words in ["One", "Two", "Hello"] {
            XCTAssertEqual(machine.handle(.queued(words)), [])
            XCTAssertEqual(machine.state, .waiting(words))
        }
        XCTAssertEqual(machine.handle(ready), [.send])
        _ = machine.handle(.queued("Hello"))
        XCTAssertEqual(machine.handle(ready), [.send])
    }
}

final class AidenLiveProjectionTests: XCTestCase {
    private typealias Projection = AidenLiveProjection<Int>

    func testEveryStateAnswersEveryEvent() {
        let states: [Projection.State] = [.none, .live(1), .lastKnown(1)]
        let table: [(Projection.Event, [Projection.State])] = [
            (.received(2), [.live(2), .live(2), .lastKnown(2)]),
            (.confirmed, [.none, .live(1), .live(1)]),
            (.lapsed, [.none, .lastKnown(1), .lastKnown(1)]),
            (.cleared, [.none, .none, .none]),
        ]
        for (event, results) in table {
            for (start, expected) in zip(states, results) {
                var projection = Projection()
                switch start {
                case .none: break
                case .live(let value): projection.handle(.received(value))
                case .lastKnown(let value): projection.handle(.received(value)); projection.handle(.lapsed)
                }
                XCTAssertEqual(projection.state, start)
                projection.handle(event)
                XCTAssertEqual(projection.state, expected, "\(event) from \(start)")
            }
        }
    }

    func testOnlyAValueCanBeLastKnown() {
        var projection = Projection()
        projection.handle(.lapsed)
        XCTAssertFalse(projection.isLastKnown)
        projection.handle(.received(3))
        projection.handle(.lapsed)
        XCTAssertTrue(projection.isLastKnown)
        XCTAssertEqual(projection.value, 3)
        projection.handle(.cleared)
        XCTAssertFalse(projection.isLastKnown)
        XCTAssertNil(projection.value)
    }
}

final class AidenSuggestionLoadMachineTests: XCTestCase {
    private typealias Machine = AidenSuggestionLoadMachine
    private let token = UUID()
    private let other = UUID()

    /// Every state, and how it is reached.
    private func machines() -> [(Machine.State, Machine)] {
        let paths: [[Machine.Event]] = [
            [],
            [.wanted(token, workspaceId: "a")],
            [.wanted(token, workspaceId: "a"), .paletteClosed],
            [.wanted(token, workspaceId: "a"), .failed(token)],
            [.wanted(token, workspaceId: "a"), .landed(token)],
        ]
        let states: [Machine.State] = [
            .due, .reading(token, closedSince: false), .reading(token, closedSince: true), .failed, .loaded,
        ]
        return zip(states, paths).map { state, path in
            var machine = Machine()
            path.forEach { machine.handle($0) }
            XCTAssertEqual(machine.state, state)
            return (state, machine)
        }
    }

    func testOnlyADueSourceIsRead() {
        for (state, start) in machines() {
            var machine = start
            let effects = machine.handle(.wanted(other, workspaceId: "a"))
            XCTAssertEqual(effects, state == .due ? [.read(other)] : [], "\(state)")
            XCTAssertEqual(machine.state, state == .due ? .reading(other, closedSince: false) : state)
        }
    }

    func testAnotherWorkspaceStartsOverAndDropsTheReadThatWasOut() {
        for (state, start) in machines() {
            var machine = start
            XCTAssertEqual(machine.handle(.wanted(other, workspaceId: "b")), [.read(other)], "\(state)")
            let moved = machine
            XCTAssertEqual(machine.state, .reading(other, closedSince: false))
            machine.handle(.landed(token))
            machine.handle(.failed(token))
            XCTAssertEqual(machine, moved, "\(state)")
            machine.handle(.landed(other))
            XCTAssertEqual(machine.handle(.wanted(token, workspaceId: "b")), [], "\(state)")
        }
    }

    func testClosingThePaletteMakesAFailedSourceDueAgain() {
        let expected: [Machine.State] = [
            .due, .reading(token, closedSince: true), .reading(token, closedSince: true), .due, .loaded,
        ]
        for ((state, start), result) in zip(machines(), expected) {
            var machine = start
            XCTAssertEqual(machine.handle(.paletteClosed), [], "\(state)")
            XCTAssertEqual(machine.state, result, "\(state)")
        }
    }

    func testAReadEndsOnlyItself() {
        let landed: [Machine.State] = [.due, .loaded, .loaded, .failed, .loaded]
        let failed: [Machine.State] = [.due, .failed, .due, .failed, .loaded]
        for (index, (state, start)) in machines().enumerated() {
            for (event, result) in [
                (Machine.Event.landed(token), landed[index]), (.failed(token), failed[index]),
                (.landed(other), state), (.failed(other), state),
            ] {
                var machine = start
                XCTAssertEqual(machine.handle(event), [], "\(event) from \(state)")
                XCTAssertEqual(machine.state, result, "\(event) from \(state)")
            }
        }
    }
}

final class AidenChatAlertMachineTests: XCTestCase {
    private typealias Machine = AidenChatAlertMachine

    private func machine(_ path: [Machine.Event]) -> Machine {
        var machine = Machine()
        path.forEach { machine.handle($0) }
        return machine
    }

    func testEveryStateAnswersEveryEvent() {
        let table: [(path: [Machine.Event], recovered: Machine.State, failed: Machine.State)] = [
            ([], .none, .recovering("new")),
            ([.reported("e")], .error("e"), .error("e")),
            ([.loadFailed("u")], .unread("u"), .recovering("new")),
            ([.recoveryFailed("r")], .none, .recovering("new")),
        ]
        for (path, recovered, failed) in table {
            XCTAssertEqual(machine(path + [.reported("new")]).state, .error("new"), "\(path)")
            XCTAssertEqual(machine(path + [.loadFailed("new")]).state, .unread("new"), "\(path)")
            for event in [Machine.Event.dismissed, .cleared, .runStarted] {
                XCTAssertEqual(machine(path + [event]).state, .none, "\(event) after \(path)")
            }
            XCTAssertEqual(machine(path + [.recoveryFailed("new")]).state, failed, "\(path)")
            XCTAssertEqual(machine(path + [.recovered]).state, recovered, "\(path)")
        }
    }

    func testTheMessageIsTheOneOnScreen() {
        XCTAssertNil(machine([]).message)
        XCTAssertEqual(machine([.reported("e")]).message, "e")
        XCTAssertEqual(machine([.recoveryFailed("r")]).message, "r")
        XCTAssertEqual(machine([.loadFailed("u")]).message, "u")
    }

    func testAnErrorOutlivesTheOutageWhateverItSays() {
        for words in ["r", "e"] {
            XCTAssertEqual(machine([.recoveryFailed("r"), .reported(words), .recovered]).state, .error(words))
        }
    }

    func testADismissedWarningReturnsOnlyWithNewsOrInANewOutage() {
        let read: [Machine.Event] = [.recoveryFailed("r"), .dismissed]
        XCTAssertEqual(machine(read + [.recoveryFailed("r")]).state, .none)
        XCTAssertEqual(machine(read + [.cleared, .recoveryFailed("r")]).state, .none)
        XCTAssertEqual(machine(read + [.recoveryFailed("other")]).state, .recovering("other"))
        XCTAssertEqual(machine(read + [.recovered, .recoveryFailed("r")]).state, .recovering("r"))
        XCTAssertEqual(machine(read + [.runStarted, .recoveryFailed("r")]).state, .recovering("r"))
        // Nobody read these.
        XCTAssertEqual(machine([.recoveryFailed("r"), .cleared, .recoveryFailed("r")]).state, .recovering("r"))
        XCTAssertEqual(machine([.reported("r"), .dismissed, .recoveryFailed("r")]).state, .recovering("r"))
        XCTAssertEqual(machine([.reported("e"), .recoveryFailed("r"), .dismissed, .recoveryFailed("r")]).state, .recovering("r"))
        // Asked for again, and it failed again.
        XCTAssertEqual(machine(read + [.loadFailed("r")]).state, .recovering("r"))
    }

    func testAFailedLoadBelongsToAnOutageThatIsStillFailing() {
        XCTAssertEqual(machine([.recoveryFailed("r"), .loadFailed("r")]).state, .recovering("r"))
        XCTAssertEqual(machine([.recoveryFailed("r"), .dismissed, .loadFailed("r")]).state, .recovering("r"))
        XCTAssertEqual(machine([.loadFailed("r"), .recoveryFailed("r")]).state, .recovering("r"))
        XCTAssertEqual(machine([.recoveryFailed("r"), .loadFailed("u")]).state, .unread("u"))
        XCTAssertEqual(machine([.recoveryFailed("r"), .loadFailed("u"), .recoveryFailed("r")]).state, .recovering("r"))
        XCTAssertEqual(machine([.recoveryFailed("r"), .recovered, .loadFailed("r")]).state, .unread("r"))
        // Its own warning was read already, so the load's words stay up.
        let asked: [Machine.Event] = [.recoveryFailed("r"), .dismissed, .loadFailed("u"), .recoveryFailed("r")]
        XCTAssertEqual(machine(asked).state, .recovering("u"))
        XCTAssertEqual(machine(asked + [.recovered]).state, .none)
        XCTAssertEqual(machine(asked + [.dismissed, .recoveryFailed("r")]).state, .none)
    }
}

final class AidenLiveRevealMachineTests: XCTestCase {
    private typealias Machine = AidenLiveRevealMachine

    /// Every state as a run reaches it, and the number of its latest tick.
    private let reached: [(path: [Machine.Event], state: Machine.State, tick: Machine.Tick)] = [
        ([], .idle, 0),
        ([.received], .revealing(1, held: false), 1),
        ([.received, .ticked(1, holdsText: true)], .revealing(2, held: true), 2),
        ([.received, .runDone], .finishing(1, held: true), 1),
        ([.received, .runDone, .ticked(1, holdsText: false), .received], .finishing(2, held: false), 2),
        ([.received, .runDone, .ticked(1, holdsText: false)], .drained, 1),
    ]

    private func check(
        _ event: (Machine.Tick) -> Machine.Event,
        _ expected: [(Machine.State, Machine.Effect?)],
        line: UInt = #line
    ) {
        for ((path, state, tick), (next, effect)) in zip(reached, expected) {
            var machine = Machine()
            path.forEach { machine.handle($0) }
            XCTAssertEqual(machine.state, state, line: line)
            XCTAssertEqual(machine.handle(event(tick)), effect, "from \(state)", line: line)
            XCTAssertEqual(machine.state, next, "from \(state)", line: line)
        }
    }

    func testReceivedTextStartsATickOnlyWhenNoneRuns() {
        check({ _ in .received }, [
            (.revealing(1, held: false), .startTick(1)),
            (.revealing(1, held: false), nil),
            (.revealing(2, held: true), nil),
            (.finishing(1, held: true), nil),
            (.finishing(2, held: false), nil),
            (.finishing(2, held: false), .startTick(2)),
        ])
    }

    func testATickRunsAgainOnlyWhileTextIsHeld() {
        check({ .ticked($0, holdsText: true) }, [
            (.idle, nil),
            (.revealing(2, held: true), .startTick(2)),
            (.revealing(3, held: true), .startTick(3)),
            (.finishing(2, held: true), .startTick(2)),
            (.finishing(3, held: true), .startTick(3)),
            (.drained, nil),
        ])
        check({ .ticked($0, holdsText: false) }, [
            (.idle, nil), (.idle, nil), (.idle, nil), (.drained, nil), (.drained, nil), (.drained, nil),
        ])
    }

    func testATickThatIsNoLongerCurrentChangesNothing() {
        check({ .ticked($0 + 7, holdsText: true) }, reached.map { ($0.state, nil) })
    }

    func testTheEndOfTheRunReleasesAHeldFragment() {
        check({ _ in .runDone }, [
            (.finishing(1, held: true), .startTick(1)),
            (.finishing(1, held: true), nil),
            (.finishing(2, held: true), nil),
            (.finishing(1, held: true), nil),
            (.finishing(2, held: true), nil),
            (.finishing(2, held: true), .startTick(2)),
        ])
    }

    func testFlushingKeepsAFinishedReplyFinishedAndReplacingStartsOver() {
        check({ _ in .flushed }, [
            (.idle, nil), (.idle, .cancelTick), (.idle, .cancelTick),
            (.drained, .cancelTick), (.drained, .cancelTick), (.drained, nil),
        ])
        check({ _ in .replaced }, [
            (.idle, nil), (.idle, .cancelTick), (.idle, .cancelTick),
            (.idle, .cancelTick), (.idle, .cancelTick), (.idle, nil),
        ])
    }

    func testHowATickCuts() {
        let cuts = reached.map { path, _, _ in
            var machine = Machine()
            path.forEach { machine.handle($0) }
            return [machine.heldLastTick, machine.isFinishing]
        }
        XCTAssertEqual(cuts, [
            [false, false], [false, false], [true, false], [true, true], [false, true], [false, true],
        ])
    }
}
