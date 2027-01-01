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
