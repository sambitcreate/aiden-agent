import XCTest

#if canImport(AidenOnTheGo)
    @testable import AidenOnTheGo
#else
    @testable import AidenAgent
#endif

/// The one entry point every machine here has, so the two promises they share
/// are checked the same way for each.
private protocol BotSessionMachine: Equatable {
    associatedtype Event
    associatedtype Effect: Equatable
    mutating func handle(_ event: Event) -> [Effect]
}

extension AidenBotApprovalMachine: BotSessionMachine {}
extension AidenBotWaitingCardMachine: BotSessionMachine {}
extension AidenBotPlanMachine: BotSessionMachine {}
extension AidenBotTurnControlMachine: BotSessionMachine {}
extension AidenBotIssueMachine: BotSessionMachine {}
extension AidenBotOutboxRestoreMachine: BotSessionMachine {}
extension AidenBotOutgoingMessage: BotSessionMachine {}
extension AidenBotFeedMachine: BotSessionMachine {}
extension AidenBotAttachmentBatchMachine: BotSessionMachine {}

private extension XCTestCase {
    /// A token that is no longer current: nothing changes, and it isn't worth a trace.
    func expectStale<Machine: BotSessionMachine>(
        _ events: [Machine.Event], in states: KeyValuePairs<String, Machine>, file: StaticString = #filePath, line: UInt = #line
    ) {
        _ = AidenMachineTrace.take(from: Machine.self)
        for (name, start) in states {
            for event in events {
                var machine = start
                XCTAssertEqual(machine.handle(event), [], "\(event) in \(name)", file: file, line: line)
                XCTAssertEqual(machine, start, "\(event) in \(name)", file: file, line: line)
            }
        }
        XCTAssertEqual(AidenMachineTrace.take(from: Machine.self), [], file: file, line: line)
    }

    /// An event the state doesn't allow: nothing changes, and it is traced.
    func expectRefused<Machine: BotSessionMachine>(
        _ event: Machine.Event, _ eventName: String, in states: KeyValuePairs<String, Machine>, file: StaticString = #filePath, line: UInt = #line
    ) {
        for (name, start) in states {
            _ = AidenMachineTrace.take(from: Machine.self)
            var machine = start
            XCTAssertEqual(machine.handle(event), [], "\(eventName) in \(name)", file: file, line: line)
            XCTAssertEqual(machine, start, "\(eventName) in \(name)", file: file, line: line)
            XCTAssertEqual(
                AidenMachineTrace.take(from: Machine.self),
                [.init(machine: String(describing: Machine.self), state: name, event: eventName)], file: file, line: line
            )
        }
    }
}

private extension BotSessionMachine {
    func after(_ events: Event...) -> Self {
        var machine = self
        events.forEach { _ = machine.handle($0) }
        return machine
    }
}

// MARK: - The approval

final class AidenBotApprovalMachineTests: XCTestCase {
    private typealias Machine = AidenBotApprovalMachine
    private let button = AidenApprovalCardButton(label: "Allow", decision: .allow, answered: "Allowed once")
    private let key = UUID()

    private func card(_ waitID: String = "first") throws -> AidenRemoteBotApproval {
        try AidenRemoteBotApproval(waitId: waitID, toolCallId: "call", toolName: "web_fetch", summary: "Read a page", canAllow: true)
    }

    private func allow(_ waitID: String = "first", scope: AidenApprovalScope? = nil) -> Machine.Answer {
        Machine.Answer(waitID: waitID, decision: .allow, scope: scope)
    }

    private func answering(scope: AidenApprovalScope? = nil) throws -> Machine {
        Machine().after(.received(try card()), .answered(allow(scope: scope), button: button, newKey: key))
    }

    func testAnOldTokenChangesNothingInAnyState() throws {
        let stale: [Machine.Event] = [.landed(99), .failed(99, .gone), .failed(99, .cancelled), .failed(99, .refused), .failed(99, .unknown)]
        expectStale(stale, in: ["idle": Machine(), "waiting": Machine().after(.received(try card())), "answering": try answering()])
        expectStale([.landed(1)], in: ["let go": try answering().after(.letGo)])
    }

    func testAnAnswerLetGoOfTakesOnlyItsOwnLineWhenItFails() throws {
        let letGo = try answering().after(.letGo)
        XCTAssertEqual(letGo.answeredButton, button)
        var failed = letGo
        XCTAssertEqual(failed.handle(.failed(1, .unknown)), [])
        XCTAssertNil(failed.answeredButton)
        XCTAssertNil(failed.card, "the next snapshot says whether it still waits")
        let newer = letGo.after(.receivedInSnapshot(try card()), .answered(allow(), button: button, newKey: UUID()), .failed(1, .unknown))
        XCTAssertEqual(newer.answeredButton, button)
        XCTAssertTrue(newer.isAnswering)
    }

    func testAnAnswerIsRefusedWithoutItsCardOrBesideAnother() throws {
        expectRefused(.answered(allow(), button: nil, newKey: UUID()), "answered", in: [
            "idle": Machine().after(.received(try card("second"))), "answering": try answering().after(.received(try card())),
        ])
        expectRefused(.answered(allow(), button: nil, newKey: UUID()), "answered", in: ["idle": Machine()])
    }

    func testAnAnswerTakesTheCardAndEachEndingSaysWhatComesBack() throws {
        var machine = Machine().after(.received(try card()))
        XCTAssertEqual(machine.handle(.answered(allow(), button: button, newKey: key)), [.clearNotice, .send(1, allow(), key: key)])
        XCTAssertNil(machine.card)
        XCTAssertEqual(machine.answeredButton, button)

        let endings: [(Machine.Event, [Machine.Effect], card: Bool, line: Bool)] = [
            (.landed(1), [], false, true),
            (.failed(1, .gone), [], false, false),
            (.failed(1, .cancelled), [], true, false),
            (.failed(1, .refused), [.reportNotSent], true, false),
            (.failed(1, .unknown), [.reportNotSent], true, false),
        ]
        for (event, effects, hasCard, hasLine) in endings {
            var ended = machine
            XCTAssertEqual(ended.handle(event), effects, "\(event)")
            XCTAssertEqual(ended.card != nil, hasCard, "\(event)")
            XCTAssertEqual(ended.answeredButton != nil, hasLine, "\(event)")
            XCTAssertFalse(ended.isAnswering)
        }
    }

    func testOnlyAnAnswerThatMayHaveArrivedGoesAgainUnderItsKey() throws {
        for (failure, keeps) in [(AidenBotAnswerFailure.unknown, true), (.cancelled, true), (.refused, false), (.gone, false)] {
            var machine = try answering().after(.failed(1, failure), .received(try card()))
            let newKey = UUID()
            XCTAssertEqual(machine.handle(.answered(allow(), button: nil, newKey: newKey)).last, .send(2, allow(), key: keeps ? key : newKey), "\(failure)")
        }
        var otherAnswer = try answering().after(.failed(1, .unknown))
        let newKey = UUID()
        XCTAssertEqual(otherAnswer.handle(.answered(allow(scope: .always), button: nil, newKey: newKey)).last, .send(2, allow(scope: .always), key: newKey))
    }

    func testAlwaysIsNotedOnlyWhileTheMacHasSaidNothingNewer() throws {
        var quiet = try answering(scope: .always)
        XCTAssertEqual(quiet.handle(.landed(1)), [.noteAlwaysRequested])
        var spoken = try answering(scope: .always).after(.received(nil))
        XCTAssertEqual(spoken.handle(.landed(1)), [])
    }

    func testANewCardTakesTheLineAndASnapshotLeavesItBehindTheCard() throws {
        let landed = try answering().after(.landed(1))
        XCTAssertNil(landed.after(.received(try card("second"))).answeredButton)
        let snapshot = landed.after(.receivedInSnapshot(try card()))
        XCTAssertNotNil(snapshot.card)
        XCTAssertEqual(snapshot.answeredButton, button)
        XCTAssertNil(snapshot.after(.turnMovedOn).answeredButton)
    }
}

// MARK: - Cards answered once

final class AidenBotWaitingCardMachineTests: XCTestCase {
    private struct Card: AidenBotWaitingCard { let waitId: String }
    private typealias Machine = AidenBotWaitingCardMachine<Card, String>
    private let key = UUID()
    private let failures: [AidenBotAnswerFailure] = [.gone, .cancelled, .refused, .unknown]

    private func answering(isAccessRequest: Bool = false) -> Machine {
        Machine(isAccessRequest: isAccessRequest).after(.received(Card(waitId: "first")), .answered("yes", newKey: key))
    }

    func testAnOldTokenChangesNothingInAnyState() {
        expectStale([.landed(99)] + failures.map { .failed(99, $0) }, in: [
            "idle": Machine(), "waiting": Machine().after(.received(Card(waitId: "first"))), "answering": answering(),
            "answered": answering().after(.landed(1)),
        ])
    }

    func testAnAnswerIsRefusedWithoutACardOrBesideAnother() {
        expectRefused(.answered("no", newKey: UUID()), "answered", in: [
            "idle": Machine(), "answering": answering(), "answering": answering().after(.received(Card(waitId: "second"))),
        ])
    }

    func testEachEndingOfAnAnswerNothingInterrupted() {
        for isAccessRequest in [false, true] {
            let start = answering(isAccessRequest: isAccessRequest)
            XCTAssertNil(start.card)
            XCTAssertNil(start.after(.landed(1)).card)
            for failure in failures {
                let ended = start.after(.failed(1, failure))
                XCTAssertEqual(ended.card, failure == .gone ? nil : Card(waitId: "first"), "\(failure)")
                XCTAssertFalse(ended.isAnswering)
            }
        }
    }

    func testWhatTheMacSentSinceTheAnswerStands() {
        let second = answering().after(.received(Card(waitId: "second")))
        let cleared = answering().after(.received(nil))
        for event in [Machine.Event.landed(1)] + failures.map({ .failed(1, $0) }) {
            XCTAssertEqual(second.after(event).card?.waitId, "second", "\(event)")
            XCTAssertNil(cleared.after(event).card, "\(event)")
        }
        for (isAccessRequest, stays) in [(false, true), (true, false)] {
            let again = answering(isAccessRequest: isAccessRequest).after(.received(Card(waitId: "first")))
            XCTAssertEqual(again.after(.landed(1)).card != nil, stays)
            XCTAssertEqual(again.after(.failed(1, .gone)).card != nil, stays)
            XCTAssertNotNil(again.after(.failed(1, .unknown)).card)
        }
    }

    func testAWaitThatEndedTakesOnlyItsOwnCardAndLeavesAnAnswerAlone() {
        for start in [Machine().after(.received(Card(waitId: "first"))), answering().after(.received(Card(waitId: "first")))] {
            XCTAssertNotNil(start.after(.ended(waitID: "other")).card)
            XCTAssertNil(start.after(.ended(waitID: "first")).card)
            XCTAssertEqual(start.after(.ended(waitID: "first")).isAnswering, start.isAnswering)
        }
    }

    func testWhichAnswersGoAgainUnderTheirKey() {
        func nextKey(_ machine: Machine, _ answer: String) -> UUID? {
            var machine = machine
            guard case let .send(_, _, _, key)? = machine.handle(.answered(answer, newKey: UUID())).first else { return nil }
            return key
        }
        for isAccessRequest in [false, true] {
            let start = answering(isAccessRequest: isAccessRequest)
            for failure in failures {
                let ended = start.after(.failed(1, failure), .received(Card(waitId: "first")))
                XCTAssertEqual(nextKey(ended, "yes") == key, failure == .cancelled || failure == .unknown, "\(failure)")
                XCTAssertNotEqual(nextKey(ended, "no"), key)
            }
            XCTAssertNotEqual(nextKey(start.after(.failed(1, .unknown), .received(Card(waitId: "second"))), "yes"), key, "another card")
            XCTAssertNotEqual(nextKey(start.after(.landed(1), .received(Card(waitId: "first"))), "yes"), key, "it landed")
            let changedTwice = start.after(.failed(1, .unknown), .answered("no", newKey: UUID()), .failed(2, .unknown))
            XCTAssertEqual(nextKey(changedTwice, "yes") == key, isAccessRequest)
        }
    }
}

// MARK: - The plan

final class AidenBotPlanMachineTests: XCTestCase {
    private typealias Machine = AidenBotPlanMachine
    private let key = UUID()

    private func plan(_ id: String = "first", status: String = "pending", title: String = "Tidy the files") throws -> AidenRemoteBotPlan {
        let object: [String: Any] = [
            "planId": id, "status": status, "title": title, "why": "You asked.", "steps": [["text": "Look", "status": "pending"]],
            "items": [["line": "Files", "details": []]],
        ]
        return try AidenRemoteJSONDecoder.decode(AidenRemoteBotPlan.self, from: JSONSerialization.data(withJSONObject: object))
    }

    private func answering() throws -> Machine {
        Machine().after(.received(try plan()), .answered(.approve, newKey: key))
    }

    func testAnOldTokenChangesNothingInAnyState() throws {
        let stale: [Machine.Event] = [.landed(99), .failed(99, .gone), .failed(99, .refused), .failed(99, .unknown)]
        expectStale(stale, in: ["none": Machine(), "waiting": Machine().after(.received(try plan())), "answering": try answering()])
        expectStale([.landed(1), .failed(1, .gone), .failed(1, .refused)], in: ["let go": try answering().after(.letGo)])
    }

    func testAnAnswerIsRefusedWithoutAPlanBesideAnotherOrWhenThePlanDoesNotOfferIt() throws {
        expectRefused(.answered(.approve, newKey: UUID()), "answered", in: [
            "none": Machine(), "answering": try answering(), "waiting": Machine().after(.received(try plan(status: "active"))),
        ])
    }

    func testEachEndingOfAnAnswerToThePlanThatStillShows() throws {
        for (event, shows, fails) in [(Machine.Event.landed(1), true, false), (.failed(1, .gone), false, false), (.failed(1, .refused), true, true), (.failed(1, .unknown), true, true)] {
            let ended = try answering().after(event)
            XCTAssertEqual(ended.plan != nil, shows, "\(event)")
            XCTAssertEqual(ended.didFail, fails, "\(event)")
            XCTAssertTrue(ended.answers.isEmpty, "\(event)")
        }
    }

    func testAnAnswerToAnEarlierPlanEndsWithoutTouchingTheOneThatShows() throws {
        let changes = [try plan("second"), try plan(status: "active"), try plan(title: "Tidy more files"), nil]
        for next in changes {
            for event in [Machine.Event.landed(1), .failed(1, .gone), .failed(1, .refused)] {
                let ended = try answering().after(.received(next), event)
                XCTAssertEqual(ended.plan, next)
                XCTAssertFalse(ended.didFail)
                XCTAssertTrue(ended.answers.isEmpty)
            }
        }
        let same = try answering().after(.received(try plan()), .failed(1, .gone))
        XCTAssertNil(same.plan, "the same plan sent again is still the one that was answered")
    }

    func testWhichAnswersGoAgainUnderTheirKey() throws {
        func nextKey(_ machine: Machine) -> UUID? {
            var machine = machine
            guard case let .send(_, _, _, key)? = machine.handle(.answered(.approve, newKey: UUID())).first else { return nil }
            return key
        }
        XCTAssertEqual(nextKey(try answering().after(.failed(1, .unknown))), key)
        XCTAssertEqual(nextKey(try answering().after(.letGo)), key, "it may still arrive")
        XCTAssertNotEqual(nextKey(try answering().after(.failed(1, .refused))), key)
        XCTAssertNotEqual(nextKey(try answering().after(.landed(1))), key)
        XCTAssertNotEqual(nextKey(try answering().after(.failed(1, .unknown), .received(nil), .received(try plan()))), key)
    }
}

// MARK: - Stop and Resume

final class AidenBotTurnControlMachineTests: XCTestCase {
    private typealias Machine = AidenBotTurnControlMachine

    private var stopping: Machine { Machine().after(.stopPressed(runStartedAt: 10)) }
    private var resuming: Machine { Machine().after(.resumePressed) }

    func testAnOldTokenChangesNothingInAnyState() {
        expectStale([.stopTaken(99), .stopFailed(99), .resumeTaken(99), .resumeFailed(99)], in: [
            "idle": Machine(), "stopping": stopping, "stop taken": stopping.after(.stopTaken(1)),
            "resuming": resuming, "resume taken": resuming.after(.resumeTaken(1)), "both": resuming.after(.stopPressed(runStartedAt: nil)),
        ])
    }

    func testAControlIsRefusedWhileItIsOnItsWayButNotBesideTheOther() {
        expectRefused(.stopPressed(runStartedAt: nil), "stopPressed", in: ["State": stopping])
        expectRefused(.resumePressed, "resumePressed", in: ["State": resuming])
        var both = resuming
        XCTAssertEqual(both.handle(.stopPressed(runStartedAt: nil)), [.sendStop(2)])
        XCTAssertEqual(both.state, .init(stop: .pressed(2), resume: .pressed(1)))
        XCTAssertEqual(both.after(.stopFailed(2)).state, .init(stop: .none, resume: .pressed(1)))
    }

    func testAStopHoldsUntilTheMacSpeaksOfItOrAnotherRunStarts() {
        XCTAssertEqual(stopping.after(.runReported(startedAt: 10)).state.stop, .pressed(1), "the Mac hasn't heard it yet")
        XCTAssertEqual(stopping.after(.runReported(startedAt: nil)).state.stop, .pressed(1))
        XCTAssertEqual(stopping.after(.runReported(startedAt: 20)).state.stop, .none)
        XCTAssertFalse(stopping.after(.runReported(startedAt: 20)).stoppedThisTurn)
        let taken = stopping.after(.stopTaken(1))
        for startedAt in [10, 20, nil] { XCTAssertEqual(taken.after(.runReported(startedAt: startedAt)).state.stop, .none) }
        XCTAssertTrue(taken.after(.runReported(startedAt: 10)).stoppedThisTurn)
        let early = Machine().after(.stopPressed(runStartedAt: nil), .runReported(startedAt: 10))
        XCTAssertEqual(early.state.stop, .none)
        XCTAssertTrue(early.stoppedThisTurn, "it was pressed before the Mac named this run")
    }

    func testTheTurnsEndTakesBothControlsAndKeepsThatItWasStopped() {
        let ended = resuming.after(.stopPressed(runStartedAt: 10), .turnReported(isRunning: false, wasRunning: true))
        XCTAssertEqual(ended.state, .init())
        XCTAssertTrue(ended.stoppedThisTurn)
        XCTAssertEqual(ended.after(.stopTaken(2), .resumeTaken(1)).state, .init(), "a late answer brings nothing back")
        XCTAssertFalse(ended.after(.stopFailed(2)).stoppedThisTurn, "it ended on its own")
        XCTAssertFalse(ended.after(.turnReported(isRunning: true, wasRunning: false)).stoppedThisTurn)
        XCTAssertTrue(ended.after(.turnReported(isRunning: true, wasRunning: true)).stoppedThisTurn)
    }

    func testAResumeHoldsUntilTheMacNamesTheRun() {
        for start in [resuming, resuming.after(.resumeTaken(1)), Machine().after(.resumeAnswered(isRunning: true))] {
            XCTAssertNotEqual(start.after(.runReported(startedAt: nil)).state.resume, .none)
            XCTAssertEqual(start.after(.runReported(startedAt: 10)).state.resume, .none)
        }
        XCTAssertEqual(resuming.after(.resumeFailed(1)).state.resume, .none)
        XCTAssertEqual(Machine().after(.resumeAnswered(isRunning: false)).state.resume, .none, "no run was resumed")
    }
}

// MARK: - "Needs you" cards

final class AidenBotIssueMachineTests: XCTestCase {
    private typealias Machine = AidenBotIssueMachine
    private let key = UUID()
    private let failures: [AidenBotAnswerFailure] = [.gone, .cancelled, .refused, .unknown]

    private func issue(_ id: String, resolved: Bool = false) throws -> AidenRemoteBotIssue {
        let object: [String: Any] = [
            "id": id, "kind": "run_stalled", "title": "It stopped", "body": "", "createdAt": "2026-11-01T09:00:00.000Z", "resolved": resolved,
            "actions": resolved ? [] : [["kind": "open_chat"], ["kind": "stop_run"]],
        ]
        return try AidenRemoteJSONDecoder.decode(AidenRemoteBotIssue.self, from: JSONSerialization.data(withJSONObject: object))
    }

    private func list() throws -> [AidenRemoteBotIssue] { [try issue("a"), try issue("b"), try issue("c")] }
    private func stop() throws -> AidenBotIssueAction { try AidenBotIssueAction(kind: .stopRun) }
    private func acting() throws -> Machine {
        Machine().after(.received(try list()), .acted(try issue("b"), try stop(), newKey: key))
    }

    func testAnOldTokenChangesNothingInAnyState() throws {
        expectStale([.landed(99)] + failures.map { .failed(99, $0) }, in: [
            "idle": Machine().after(.received(try list())), "acting": try acting(), "acted": try acting().after(.landed(1)),
        ])
    }

    func testAnActionIsRefusedBesideAnotherOnAClearedCardOrWhenTheCardDoesNotOfferIt() throws {
        let settled = Machine().after(.received([try issue("b", resolved: true)]))
        expectRefused(.acted(try issue("b"), try stop(), newKey: UUID()), "acted", in: [
            "idle": Machine(), "idle": settled, "acting": try acting().after(.received(try list())),
        ])
        expectRefused(.acted(try issue("b"), try AidenBotIssueAction(kind: .keepWaiting), newKey: UUID()), "acted", in: [
            "idle": Machine().after(.received(try list())),
        ])
    }

    func testAnActionTakesItsCardAndOnlyAFailureNothingInterruptedPutsItBackInPlace() throws {
        let start = try acting()
        XCTAssertEqual(start.issues.map(\.id), ["a", "c"])
        XCTAssertEqual(start.after(.landed(1)).issues.map(\.id), ["a", "c"])
        for failure in failures {
            XCTAssertEqual(start.after(.failed(1, failure)).issues, try list(), "\(failure)")
            for next in [try list(), [try issue("c")], []] {
                XCTAssertEqual(start.after(.received(next), .failed(1, failure)).issues, next, "the Mac's newer list stands")
            }
        }
    }

    func testOpeningTheChatNeverMovesTheCard() throws {
        let opening = Machine().after(.received(try list()), .acted(try issue("b"), try AidenBotIssueAction(kind: .openChat), newKey: key))
        XCTAssertEqual(opening.actingIssue?.id, "b")
        for event in [Machine.Event.landed(1)] + failures.map({ .failed(1, $0) }) { XCTAssertEqual(opening.after(event).issues, try list()) }
    }

    func testOnlyAnActionThatMayHaveArrivedGoesAgainUnderItsKey() throws {
        func nextKey(_ machine: Machine) throws -> UUID? {
            var machine = machine.after(.received(try list()))
            guard case let .send(_, _, _, key)? = machine.handle(.acted(try issue("b"), try stop(), newKey: UUID())).first else { return nil }
            return key
        }
        for failure in failures { XCTAssertEqual(try nextKey(try acting().after(.failed(1, failure))) == key, failure.keepsKey, "\(failure)") }
        XCTAssertNotEqual(try nextKey(try acting().after(.landed(1))), key)
    }
}

// MARK: - The outbox's restore

final class AidenBotOutboxRestoreMachineTests: XCTestCase {
    private typealias Machine = AidenBotOutboxRestoreMachine

    private var states: [(name: String, machine: Machine)] {
        let reading = Machine().after(.needed)
        return [("unread", Machine()), ("reading", reading), ("done", reading.after(.merged(1))), ("ownerGone", reading.after(.ownerGone(1)))]
    }

    func testAnOldReadChangesNothingInAnyState() {
        for (name, machine) in states { expectStale([.merged(99), .ownerGone(99)], in: [name: machine]) }
        expectStale([.merged(1), .ownerGone(1)], in: ["purged while it read": Machine().after(.needed, .purged)])
    }

    func testTheFileIsReadOnceWhateverAsksForIt() {
        for (name, machine) in states {
            var machine = machine
            XCTAssertEqual(machine.handle(.needed), name == "unread" ? [.read(1)] : [], name)
        }
    }

    func testAPurgeEndsTheWaitForTheFileFromEveryState() {
        for (name, machine) in states {
            var machine = machine
            XCTAssertEqual(machine.handle(.purged), name == "reading" ? [.cancelRead] : [], name)
            XCTAssertEqual(machine.state, .done, name)
        }
    }
}

// MARK: - A message on its way

final class AidenBotOutgoingMessageTests: XCTestCase {
    private typealias Machine = AidenBotOutgoingMessage
    private let key = UUID()
    private let start = Date(timeIntervalSince1970: 1_000_000)

    private func sent(at date: Date? = nil) -> Machine {
        Machine(key: key, text: "Hi", mode: nil, enqueuedWhileRunning: false, retryOf: nil, createdAt: date ?? start)
    }
    private func outNow() throws -> Machine { sent().after(.frozen(try AidenBotMessageRequest(text: "Hi"), baseline: ["entry_1"])) }
    private func lost(_ machine: Machine, lastTry: Bool = false) -> Machine {
        machine.after(.failed(key: key, isAmbiguous: true, lostUpload: false, maxAttempts: lastTry ? 1 : 4))
    }
    private func refused(_ machine: Machine, lostUpload: Bool = false) -> Machine {
        machine.after(.failed(key: key, isAmbiguous: false, lostUpload: lostUpload, maxAttempts: 4))
    }

    /// One of each, by the name its phase is traced under.
    private func states() throws -> [(phase: String, machine: Machine)] {
        let out = try outNow()
        let echoed = out.after(.echoed(.init(entryID: "entry_2", submissionID: "99")))
        let taken = out.after(.took(key: key, submissionID: "17"))
        return [
            ("waiting", sent()), ("waiting", out), ("waiting", lost(out)), ("waiting", echoed), ("waiting", lost(echoed)),
            ("taken", taken), ("taken", taken.after(.notShown(at: start, isSnapshot: true, grace: 10))),
            ("failed", lost(out, lastTry: true)), ("failed", refused(out)), ("failed", refused(out, lostUpload: true)),
        ]
    }

    func testTheAnswerToAnEarlierKeyChangesNothingInAnyState() throws {
        let stale: [Machine.Event] = [
            .took(key: UUID(), submissionID: "17"), .failed(key: UUID(), isAmbiguous: true, lostUpload: false, maxAttempts: 4),
        ]
        for (phase, machine) in try states() { expectStale(stale, in: [phase: machine]) }
    }

    func testEventsAPhaseDoesNotAllowAreRefused() throws {
        let request = try AidenBotMessageRequest(text: "Hi")
        let events: [(name: String, event: Machine.Event, allowed: Set<String>)] = [
            ("gaveUp", .gaveUp, ["waiting"]),
            ("notShown", .notShown(at: start, isSnapshot: true, grace: 10), ["taken"]),
        ]
        for (phase, machine) in try states() {
            for (name, event, allowed) in events where !allowed.contains(phase) { expectRefused(event, name, in: [phase: machine]) }
            if machine.request != nil {
                expectRefused(.frozen(request, baseline: []), "frozen", in: [phase: machine])
                expectRefused(.uploadsLapsed, "uploadsLapsed", in: [phase: machine])
            }
            if phase == "taken" { expectRefused(.took(key: key, submissionID: "17"), "took", in: [phase: machine]) }
            if phase != "waiting" {
                expectRefused(.failed(key: key, isAmbiguous: true, lostUpload: false, maxAttempts: 4), "failed", in: [phase: machine])
            }
            if phase != "failed" { expectRefused(.retried(newKey: UUID(), at: start), "retried", in: [phase: machine]) }
            if !machine.mayHaveReachedMac { expectRefused(.echoed(.init(entryID: "entry_3", submissionID: nil)), "echoed", in: [phase: machine]) }
        }
        let out = try outNow()
        for failed in [refused(out), refused(out, lostUpload: true)] {
            expectRefused(.queued(submissionID: "17"), "queued", in: ["failed": failed])
        }
        expectRefused(.retried(newKey: UUID(), at: start), "retried", in: ["failed": refused(out, lostUpload: true)])
    }

    func testAMessageKeepsItsKeyUnlessTheMacTurnedItDownOrNeverSawIt() throws {
        let newKey = UUID()
        func keyAfterRetry(_ machine: Machine) -> UUID { machine.after(.retried(newKey: newKey, at: start)).key }
        let out = try outNow()
        XCTAssertEqual(keyAfterRetry(lost(out, lastTry: true)), key)
        XCTAssertEqual(keyAfterRetry(out.after(.gaveUp)), key)
        XCTAssertEqual(keyAfterRetry(lost(out).after(.gaveUp)), key)
        XCTAssertEqual(keyAfterRetry(refused(out)), newKey)
        XCTAssertEqual(keyAfterRetry(sent().after(.gaveUp)), newKey)

        let again = lost(out, lastTry: true).after(.retried(newKey: newKey, at: start.addingTimeInterval(60)))
        XCTAssertEqual(again.request, out.request)
        XCTAssertEqual(again.connectionAttempts, 0)
        XCTAssertEqual(again.createdAt, start.addingTimeInterval(60), "its day starts again")
        XCTAssertNil(refused(out).after(.retried(newKey: newKey, at: start)).request)
    }

    func testALostTryKeepsItsPlaceUntilTheTriesRunOut() throws {
        var message = try outNow()
        for attempt in 1...3 {
            XCTAssertEqual(message.handle(.failed(key: key, isAmbiguous: true, lostUpload: false, maxAttempts: 4)), [.retryLater(attempts: attempt)])
            XCTAssertTrue(message.isDeferred)
            XCTAssertEqual(message.after(.revisited(at: start)).phase, .waiting(isDeferred: false, mayHaveArrived: true))
            message.handle(.woken)
            XCTAssertEqual(message.phase, .waiting(isDeferred: false, mayHaveArrived: true))
        }
        XCTAssertEqual(message.handle(.failed(key: key, isAmbiguous: true, lostUpload: false, maxAttempts: 4)), [])
        XCTAssertEqual(message.phase, .failed(.mayHaveArrived))
    }

    func testAnEntryStandsForAMessageOnlyUntilItsOwnAnswer() throws {
        func answered(_ submissionID: String?, by event: Machine.Event) throws -> (effects: [Machine.Effect], message: Machine) {
            var message = try outNow().after(.echoed(.init(entryID: "entry_2", submissionID: submissionID)))
            return (message.handle(event), message)
        }
        let receipt = Machine.Event.took(key: key, submissionID: "17")
        XCTAssertEqual(try answered(nil, by: receipt).effects, [.remove])
        XCTAssertEqual(try answered("17", by: receipt).effects, [.remove])
        let other = try answered("99", by: receipt)
        XCTAssertEqual(other.effects, [.releaseEntry("entry_2")])
        XCTAssertEqual(other.message.phase, .taken(submissionID: "17", unheldSince: nil, onEarlierVisit: false))
        XCTAssertEqual(other.message.foreignSubmissionIDs, ["99"])

        let lastTry = Machine.Event.failed(key: key, isAmbiguous: true, lostUpload: false, maxAttempts: 1)
        XCTAssertEqual(try answered(nil, by: lastTry).effects, [.remove])
        XCTAssertEqual(try answered("99", by: lastTry).effects, [.releaseEntry("entry_2")])
        XCTAssertEqual(try answered("99", by: lastTry).message.phase, .failed(.mayHaveArrived))
        for end in [Machine.Event.gaveUp, .failed(key: key, isAmbiguous: false, lostUpload: false, maxAttempts: 4)] {
            XCTAssertEqual(try answered("99", by: end).effects, [.releaseEntry("entry_2")])
            XCTAssertNil(try answered("99", by: end).message.echo)
        }
        for settled in [try outNow().after(receipt), lost(try outNow(), lastTry: true)] {
            var message = settled
            XCTAssertEqual(message.handle(.echoed(.init(entryID: "entry_2", submissionID: nil))), [.remove])
        }
    }

    func testATakenMessageGoesOnlyAfterItWasMissingForTheWholeGrace() throws {
        func missing(_ seconds: TimeInterval, isSnapshot: Bool = true) -> Machine.Event {
            .notShown(at: start.addingTimeInterval(seconds), isSnapshot: isSnapshot, grace: 10)
        }
        let taken = try outNow().after(.took(key: key, submissionID: "17"))
        XCTAssertEqual(taken.after(missing(0, isSnapshot: false)), taken, "only a snapshot can say so first")
        var unheld = taken.after(missing(0))
        XCTAssertEqual(unheld.handle(missing(9)), [])
        XCTAssertEqual(unheld.handle(missing(10, isSnapshot: false)), [.remove])
        XCTAssertEqual(unheld.after(.queued(submissionID: "17")).phase, taken.phase, "the Mac shows it again")

        XCTAssertFalse(taken.after(.revisited(at: start)).isHiddenUntilShown)
        var revisited = unheld.after(.revisited(at: start.addingTimeInterval(60)))
        XCTAssertTrue(revisited.isHiddenUntilShown)
        XCTAssertEqual(revisited.handle(missing(69)), [], "its grace starts over")
        XCTAssertFalse(revisited.after(.queued(submissionID: "17")).isHiddenUntilShown)
    }

    func testAnotherVisitForgetsWhatTheLastOneSawAndADayIsTheLimit() throws {
        let day = start.addingTimeInterval(AidenBotOutboxStore.lifetime)
        let seen = try outNow().after(.echoed(.init(entryID: "entry_2", submissionID: "99")))
        let revisited = seen.after(.revisited(at: start))
        XCTAssertNil(revisited.echo)
        XCTAssertEqual(revisited.foreignSubmissionIDs, ["99"])
        XCTAssertNil(try outNow().after(.queued(submissionID: "17"), .revisited(at: start)).queuedID)
        XCTAssertEqual(try outNow().after(.revisited(at: day)).phase, .failed(.mayHaveArrived))
        XCTAssertEqual(sent().after(.revisited(at: day)).phase, .failed(.refused))
        XCTAssertEqual(sent().after(.revisited(at: day.addingTimeInterval(-1))).status, .sending)
        XCTAssertEqual(sent().after(.uploadsLapsed).phase, .failed(.uploadsGone))
    }
}

// MARK: - A batch of attachments

final class AidenBotAttachmentBatchMachineTests: XCTestCase {
    private typealias Machine = AidenBotAttachmentBatchMachine
    private var attaching: Machine { Machine().after(.started) }
    private var uploading: Machine { attaching.after(.uploading(1, index: 1, count: 3)) }

    func testAnOldBatchChangesNothingInAnyState() {
        let stale: [Machine.Event] = [.uploading(99, index: 0, count: 1), .progressed(99, index: 1, fraction: 1), .ended(99)]
        expectStale(stale, in: [
            "idle": Machine(), "attaching": attaching, "uploading": uploading, "stopping": uploading.after(.stopped), "ended": attaching.after(.ended(1)),
        ])
        expectStale([.ended(1), .uploading(1, index: 2, count: 3)], in: ["the next batch": uploading.after(.stopped, .started)])
    }

    func testABatchIsRefusedBesideAnotherButNotBesideAStoppedOne() {
        expectRefused(.started, "started", in: ["attaching": attaching, "attaching": uploading])
        var stopped = uploading.after(.stopped)
        XCTAssertEqual(stopped.handle(.started), [.attach(2)])
        XCTAssertNil(stopped.progress, "it doesn't take on the stopped batch's progress")
    }

    func testStopFreesTheComposerAtOnceAndTheCardsGoWithTheBatch() {
        var machine = uploading
        XCTAssertEqual(machine.handle(.stopped), [.cancel])
        XCTAssertFalse(machine.isAttaching)
        XCTAssertEqual(machine.handle(.stopped), [])
        XCTAssertEqual(machine.after(.progressed(1, index: 1, fraction: 1)), machine)
        XCTAssertEqual(machine.handle(.ended(1)), [.clearCards])
        XCTAssertEqual(machine.state, .idle)
        XCTAssertEqual(Machine().after(.stopped), Machine())
    }

    func testProgressOnlyMovesForwardWithinTheFileThatIsOut() {
        XCTAssertNil(attaching.after(.progressed(1, index: 0, fraction: 0.5)).progress)
        let half = uploading.after(.progressed(1, index: 1, fraction: 0.5))
        XCTAssertEqual(half.progress?.fraction, 0.5)
        XCTAssertEqual(half.after(.progressed(1, index: 1, fraction: 0.2)), half)
        XCTAssertEqual(half.after(.progressed(1, index: 0, fraction: 1)), half)
        XCTAssertEqual(half.after(.uploading(1, index: 2, count: 3)).progress, AidenUploadProgress(index: 2, count: 3, fraction: 0))
    }
}

// MARK: - The live feed

final class AidenBotFeedMachineTests: XCTestCase {
    private typealias Machine = AidenBotFeedMachine
    private let listener = UUID()
    private let now = ContinuousClock.now

    private func later(_ milliseconds: Int) -> Machine.Instant { now.advanced(by: .milliseconds(milliseconds)) }
    private func woken(_ milliseconds: Int = 0) -> Machine.Event { .woken(at: later(milliseconds), grace: .milliseconds(1500)) }
    private func due(hasSession: Bool = true) -> Machine.Event { .connectionDue(listener: listener, hasSession: hasSession) }

    private var open: Machine { Machine().after(.started(listener: listener), due()) }
    /// Every state, by the name it is traced under.
    private var states: [(name: String, machine: Machine)] {
        let token = open.token
        return [
            ("stopped", Machine()), ("stopped", open.after(.stopped(listener: listener))), ("due", Machine().after(.started(listener: listener))),
            ("open", open), ("open", open.after(.frame(token))), ("open", open.after(woken())), ("waiting", open.after(.ended(token, at: now))),
        ]
    }

    func testAnOldConnectionChangesNothingInAnyState() {
        let stale: [Machine.Event] = [
            .firstFrameLate(99, hasSession: false), .frame(99), .failed(99, mayReadSession: true), .ended(99, at: now), .waited(99),
            .stopped(listener: UUID()), .connectionDue(listener: UUID(), hasSession: true), .graceEnded(99),
        ]
        for (name, machine) in states { expectStale(stale, in: [name: machine]) }
    }

    func testAConnectionOpensOnlyWhenOneIsDue() {
        for (name, machine) in states where name == "open" || name == "waiting" { expectRefused(due(), "connectionDue", in: [name: machine]) }
    }

    func testAnotherListenerTakesOverAndTheOneBeforeLetsGo() {
        let next = UUID()
        for (name, machine) in states {
            var machine = machine
            let effects: [Machine.Effect] = ["open": [.endConnection], "waiting": [.cancelWait]][name] ?? []
            XCTAssertEqual(machine.handle(.started(listener: next)), effects, name)
            XCTAssertEqual(machine.state, .due, name)
            expectStale([.stopped(listener: listener), due(), .ended(machine.token, at: now)], in: [name: machine])
        }
    }

    func testEachFailureWaitsLongerAndOnlyAFrameStartsOver() {
        var machine = open
        for seconds in [1.0, 2, 4, 8, 16, 30, 30] {
            let token = machine.token
            machine = machine.after(.failed(token, mayReadSession: false))
            XCTAssertEqual(machine.handle(.ended(token, at: now)), [.wait(token, seconds: seconds)])
            XCTAssertTrue(machine.isDown)
            machine = machine.after(.waited(token), due())
            XCTAssertTrue(machine.isDown, "until the next connection has a frame")
        }
        var closed = machine
        XCTAssertEqual(closed.handle(.ended(closed.token, at: now)), [.wait(closed.token, seconds: 30)], "a close without a frame is no better")
        machine = machine.after(.frame(machine.token))
        XCTAssertFalse(machine.isDown)
        XCTAssertEqual(machine.handle(.ended(machine.token, at: now)), [.wait(machine.token, seconds: 0.2)])
        XCTAssertFalse(machine.isDown, "a clean close doesn't flash the word")
    }

    func testAWakeOpensAgainAtOnceAndQuietly() {
        let dropped = open.after(.failed(open.token, mayReadSession: false), .ended(open.token, at: now))
        for (start, effect) in [(open, Machine.Effect.endConnection), (dropped, .cancelWait)] {
            var machine = start
            XCTAssertTrue(machine.handle(woken()).contains(effect))
            XCTAssertFalse(machine.isDown)
        }
        XCTAssertEqual(open.after(woken(), .ended(open.token, at: now)).state, .due)
        XCTAssertEqual(dropped.after(woken()).state, .due)

        let replacement = dropped.after(woken(), due())
        for (milliseconds, seconds, isDown) in [(1499, 0.25, false), (1500, 2, true)] {
            var machine = replacement.after(.failed(replacement.token, mayReadSession: false))
            XCTAssertEqual(
                machine.handle(.ended(machine.token, at: later(milliseconds))), [.wait(machine.token, seconds: seconds)],
                "the failures before it still count"
            )
            XCTAssertEqual(machine.isDown, isDown)
        }
    }

    func testWakesCloseTogetherAreOneUntilAFrameComes() {
        let replacement = open.after(woken(), .ended(open.token, at: now), due())
        XCTAssertEqual(replacement.after(woken(499)), replacement)
        XCTAssertEqual(replacement.after(woken(500)).state, .open(replacement.token, isEnding: true))
        XCTAssertEqual(replacement.after(.frame(replacement.token), woken(1)).state, .open(replacement.token, isEnding: true))
    }

    func testTheGraceEndsInABannerUnlessAFrameCameOrNobodyListens() throws {
        for (name, machine) in states {
            var machine = machine.after(.frame(machine.token))
            guard case let .endGrace(token, _)? = machine.handle(woken(10_000)).last else { return XCTFail("\(name): no grace") }
            XCTAssertFalse(machine.isDown, name)
            XCTAssertEqual(machine.after(.graceEnded(token)).isDown, name != "stopped", name)
            let wokenAgain = machine.after(woken(20_000))
            XCTAssertEqual(wokenAgain.after(.graceEnded(token)), wokenAgain, "\(name): an earlier wake's grace is over")

            machine = machine.after(.ended(machine.token, at: now), due())
            guard name != "stopped" else { continue }
            let live = machine.after(.frame(machine.token))
            XCTAssertEqual(live.after(.graceEnded(token)), live, name)
        }
    }

    func testOnlyAConnectionsFirstFrameSaysTheMacIsReached() {
        var machine = open
        for expected in [[Machine.Effect.reached], []] { XCTAssertEqual(machine.handle(.frame(machine.token)), expected) }
        machine = machine.after(.ended(machine.token, at: now), .waited(machine.token), due())
        XCTAssertEqual(machine.handle(.frame(machine.token)), [.reached])
    }

    func testAFrameLeftFromAnEndingConnectionLeavesTheNextOneItsGrace() throws {
        var machine = open
        guard case let .endGrace(token, _)? = machine.handle(woken()).last else { return XCTFail("no grace") }
        XCTAssertEqual(machine.handle(.frame(machine.token)), [])
        XCTAssertEqual(machine.after(woken(499)), machine, "the same wake, with nothing new heard")
        XCTAssertTrue(machine.after(.ended(machine.token, at: now), due(), .graceEnded(token)).isDown)
        let late = machine.after(.graceEnded(token))
        XCTAssertTrue(late.after(.frame(late.token)).isDown)
    }

    func testAReopenedFeedStartsFreshOnItsNextConnectionWheneverThatIs() {
        for (name, machine) in states {
            var machine = machine
            let effects = machine.handle(.reopened)
            XCTAssertEqual(effects, name == "open" ? [.endConnection] : [], name)
            if name == "waiting" { XCTAssertEqual(machine.state, .waiting(open.token), "it opens with the new grants when its wait is over") }
        }
        // What the ending connection still delivers doesn't count as the fresh start.
        var machine = open.after(.reopened, .frame(open.token), .ended(open.token, at: now))
        XCTAssertEqual(machine.handle(due()), [.connect(machine.token, resumes: false)])
        machine = open.after(.reopened, .ended(open.token, at: now), due())
        machine = machine.after(.frame(machine.token), .ended(machine.token, at: now), .waited(machine.token))
        XCTAssertEqual(machine.handle(due()), [.connect(machine.token, resumes: true)])
    }

    func testTheSessionIsReadOnceInAnOutageAndOnlyBeforeThereIsOne() {
        var first = Machine().after(.started(listener: listener))
        XCTAssertEqual(first.handle(due(hasSession: false)), [.watchForFirstFrame(first.token), .connect(first.token, resumes: false)])
        for event in [Machine.Event.firstFrameLate(first.token, hasSession: false), .failed(first.token, mayReadSession: true)] {
            var machine = first
            XCTAssertEqual(machine.handle(event), [.readSession])
            XCTAssertEqual(machine.handle(.failed(machine.token, mayReadSession: true)), [])
            machine = machine.after(.ended(machine.token, at: now), .waited(machine.token))
            XCTAssertEqual(machine.handle(due(hasSession: false)), [.connect(machine.token, resumes: false)])
            XCTAssertEqual(machine.after(.frame(machine.token)).handling(.failed(machine.token, mayReadSession: true)), [.readSession])
        }
        XCTAssertEqual(first.handling(.firstFrameLate(first.token, hasSession: true)), [])
        XCTAssertEqual(first.after(.frame(first.token)).handling(.firstFrameLate(first.token, hasSession: false)), [])
    }
}

private extension AidenBotFeedMachine {
    /// The connection that is open, waited after, or was last opened.
    var token: Token {
        switch state {
        case .open(let token, _), .waiting(let token): token
        case .stopped, .due: 0
        }
    }

    func handling(_ event: Event) -> [Effect] {
        var machine = self
        return machine.handle(event)
    }
}
