import SwiftUI
import XCTest
@testable import AidenOnTheGo

/// The Inbox's prompt cards over a fake machine: reads start and stop with
/// the cards, a late read never lands over newer state, and an answer shows
/// at once and comes back if the machine doesn't take it.
@MainActor
final class AidenPendingPromptLoaderTests: XCTestCase {
    private let full = AidenPendingPromptAccess(canObserve: true, canRespondToApprovals: true, canWriteSchedules: true, canRespondToQuestions: true)

    /// A machine whose run streams and answers the test drives by hand.
    @MainActor
    private final class Machine {
        var access: AidenPendingPromptAccess
        var supportsPromptSnapshot = false
        private(set) var snapshotRequests: [AidenHostObjectID] = []
        private var queuedSnapshots: [Result<AidenCurrentRunPendingPrompt, Error>] = []
        private(set) var streams: [AidenHostObjectID: [AsyncThrowingStream<AidenRemoteRunEvent, Error>.Continuation]] = [:]
        private(set) var terminated: [AidenHostObjectID] = []
        private(set) var approvals: [(AidenHostObjectID, AidenPendingPromptChoice)] = []
        private(set) var replies: [(AidenHostObjectID, AidenPendingQuestionReply)] = []
        /// Rows whose answer the loader reported as taken, in order.
        private(set) var refreshed: [AidenHostObjectID] = []
        /// What each settled answer told the row's Live Activity, in order.
        private(set) var settlements: [AidenPendingPromptSettlement] = []
        private var pending: [CheckedContinuation<Void, Error>] = []

        init(access: AidenPendingPromptAccess) { self.access = access }

        var readCount: Int { streams.values.map(\.count).reduce(0, +) }
        var answersOut: Int { pending.count }

        func open(_ id: AidenHostObjectID) -> AsyncThrowingStream<AidenRemoteRunEvent, Error> {
            let (stream, continuation) = AsyncThrowingStream<AidenRemoteRunEvent, Error>.makeStream()
            continuation.onTermination = { [weak self] reason in
                guard case .cancelled = reason else { return }
                Task { @MainActor in self?.terminated.append(id) }
            }
            streams[id, default: []].append(continuation)
            return stream
        }

        func send(_ event: AidenRemoteRunEvent, to id: AidenHostObjectID, read: Int = -1) {
            guard let reads = streams[id] else { return }
            reads[read < 0 ? reads.count + read : read].yield(event)
        }

        func waitForAnswer() async throws {
            try await withCheckedThrowingContinuation { pending.append($0) }
        }

        func settleAnswer(with error: Error? = nil) {
            guard !pending.isEmpty else { return }
            let next = pending.removeFirst()
            if let error { next.resume(throwing: error) } else { next.resume() }
        }

        func queueSnapshot(_ result: Result<AidenCurrentRunPendingPrompt, Error>) {
            queuedSnapshots.append(result)
        }

        func recordApproval(_ id: AidenHostObjectID, _ choice: AidenPendingPromptChoice) { approvals.append((id, choice)) }
        func recordReply(_ id: AidenHostObjectID, _ reply: AidenPendingQuestionReply) { replies.append((id, reply)) }

        var source: AidenPendingPromptSource {
            AidenPendingPromptSource(
                access: { [unowned self] _ in access },
                events: { [unowned self] id in open(id) },
                snapshot: { [unowned self] id in
                    guard supportsPromptSnapshot else { return nil }
                    snapshotRequests.append(id)
                    let next = queuedSnapshots.isEmpty ? nil : queuedSnapshots.removeFirst()
                    return {
                        guard let next else { throw URLError(.networkConnectionLost) }
                        return try next.get()
                    }
                },
                respondToApproval: { [unowned self] id, _, choice in
                    recordApproval(id, choice)
                    try await waitForAnswer()
                },
                respondToQuestion: { [unowned self] id, _, reply, _ in
                    recordReply(id, reply)
                    try await waitForAnswer()
                },
                answered: { [unowned self] id in refreshed.append(id) },
                settled: { [unowned self] _, settlement in settlements.append(settlement) }
            )
        }
    }

    private func id(_ chat: String) -> AidenHostObjectID {
        AidenHostObjectID(instanceId: "mac-a", deviceId: "phone", objectId: chat)
    }

    private func approvalEvent(_ approvalId: String = "approval-1", runId: String = "run-1") throws -> AidenRemoteRunEvent {
        try AidenPendingPromptTests.event(
            runId: runId,
            type: "approval_required",
            payload: AidenDemoInboxPrompts.approvalPayload(approvalId: approvalId)
        )
    }

    private func questionEvent() throws -> AidenRemoteRunEvent {
        try AidenPendingPromptTests.event(type: "question_required", payload: AidenDemoInboxPrompts.questionPayload(promptId: "prompt-1"))
    }

    private func approvalResolvedEvent(_ approvalId: String) throws -> AidenRemoteRunEvent {
        try AidenPendingPromptTests.event(type: "approval_resolved", payload: ["approvalId": approvalId, "decision": "allow"])
    }

    private func questionResolvedEvent() throws -> AidenRemoteRunEvent {
        try AidenPendingPromptTests.event(type: "question_resolved", payload: ["promptId": "prompt-1", "outcome": "answered"])
    }

    private func endedEvent() throws -> AidenRemoteRunEvent {
        try AidenPendingPromptTests.event(type: "run.ended", payload: ["runId": "run-1", "chatId": "chat-1", "state": "done"])
    }

    private func serverError(_ status: Int, code: String, details: String = "") throws -> AidenRemoteClientError {
        let body = try AidenRemoteJSONDecoder.decode(
            AidenRemoteErrorEnvelope.Body.self,
            from: Data(#"{"code":"\#(code)","message":"Refused.","requestId":"req-1","retryable":false\#(details)}"#.utf8)
        )
        return .server(statusCode: status, body: body)
    }

    private func eventually(
        _ what: String,
        timeout: TimeInterval = 2,
        file: StaticString = #filePath,
        line: UInt = #line,
        _ condition: () -> Bool
    ) async {
        let deadline = Date().addingTimeInterval(timeout)
        while !condition() {
            guard Date() < deadline else { return XCTFail("Timed out waiting for \(what)", file: file, line: line) }
            try? await Task.sleep(for: .milliseconds(5))
        }
    }

    private func loadedApproval(_ loader: AidenPendingPromptLoader, _ row: AidenHostObjectID) throws -> AidenPendingApprovalPrompt {
        guard case .loaded(.approval(let prompt)) = loader.entry(for: row) else {
            throw AidenPendingPromptTests.WrongEvent()
        }
        return prompt
    }

    // MARK: Reading

    func testACardShowsItsSkeletonThenTheRunsApproval() async throws {
        let machine = Machine(access: full)
        let loader = AidenPendingPromptLoader(source: machine.source)
        let row = id("chat-1")
        XCTAssertTrue(loader.showsCard(for: row), "A card on a machine that lets the phone read runs")

        loader.appear(row, key: "v1")
        XCTAssertEqual(loader.entry(for: row), .loading)
        machine.send(try approvalEvent(), to: row)
        await eventually("the approval") { loader.entry(for: row)?.prompt != nil }

        let prompt = try loadedApproval(loader, row)
        XCTAssertEqual(prompt.command, AidenDemoInboxPrompts.command)
        XCTAssertEqual(prompt.runId, "run-1")
        await eventually("the read to close") { machine.terminated.contains(row) }
    }

    func testAMachineThatDoesntLetThePhoneReadRunsKeepsThePlainRowUntilItDoes() async throws {
        let machine = Machine(access: .none)
        let loader = AidenPendingPromptLoader(source: machine.source)
        let row = id("chat-1")
        XCTAssertFalse(loader.showsCard(for: row))
        XCTAssertFalse(loader.canRead(row))
        loader.appear(row, key: "v1")
        XCTAssertFalse(loader.showsCard(for: row), "A card showed on a machine it can't read")
        XCTAssertEqual(machine.readCount, 0, "It read a run it may not")

        // The machine comes back within the same version of the row: the
        // card reads then, not only once the row changes.
        machine.access = full
        XCTAssertTrue(loader.canRead(row))
        loader.appear(row, key: "v1")
        XCTAssertEqual(machine.readCount, 1, "A machine that came back was never read")
        machine.send(try approvalEvent(), to: row)
        await eventually("the approval") { loader.entry(for: row)?.prompt != nil }
    }

    func testAPromptTheReplayShowsAsResolvedNeverLands() async throws {
        let machine = Machine(access: full)
        let loader = AidenPendingPromptLoader(source: machine.source, settleDelay: .milliseconds(40))
        let row = id("chat-1")
        loader.appear(row, key: "v1")
        // The host replays the run: an approval already answered, then the
        // one still open.
        machine.send(try approvalEvent("approval-answered"), to: row)
        machine.send(try approvalResolvedEvent("approval-answered"), to: row)
        machine.send(try approvalEvent("approval-open"), to: row)
        await eventually("the open approval") { loader.entry(for: row)?.prompt != nil }
        XCTAssertEqual(try loadedApproval(loader, row).approvalId, "approval-open")
    }

    func testARunWhoseOnlyPromptWasAlreadyAnsweredKeepsThePlainRow() async throws {
        let machine = Machine(access: full)
        let loader = AidenPendingPromptLoader(source: machine.source, settleDelay: .milliseconds(40))
        let approval = id("approval"), question = id("question")
        loader.appear(approval, key: "v1")
        loader.appear(question, key: "v1")
        machine.send(try approvalEvent(), to: approval)
        machine.send(try approvalResolvedEvent("approval-1"), to: approval)
        machine.send(try questionEvent(), to: question)
        machine.send(try questionResolvedEvent(), to: question)

        await eventually("both to settle") {
            loader.entry(for: approval) == .unavailable && loader.entry(for: question) == .unavailable
        }
        XCTAssertFalse(loader.showsCard(for: approval), "A card offered an approval already answered")
        XCTAssertFalse(loader.showsCard(for: question), "A card offered a question already answered")
    }

    func testARunThatEndsOrSaysNothingInTimeFallsBackToThePlainRow() async throws {
        let machine = Machine(access: full)
        let loader = AidenPendingPromptLoader(source: machine.source, readTimeout: .milliseconds(80))
        let ended = id("ended"), quiet = id("quiet")
        loader.appear(ended, key: "v1")
        loader.appear(quiet, key: "v1")
        machine.send(try endedEvent(), to: ended)

        await eventually("both to settle") {
            loader.entry(for: ended) == .unavailable && loader.entry(for: quiet) == .unavailable
        }
        XCTAssertFalse(loader.showsCard(for: ended))
        XCTAssertFalse(loader.showsCard(for: quiet))
    }

    func testAReadForAnOlderVersionOfTheRowNeverLandsOverTheNewerOne() async throws {
        let machine = Machine(access: full)
        let loader = AidenPendingPromptLoader(source: machine.source)
        let row = id("chat-1")
        loader.appear(row, key: "v1")
        loader.appear(row, key: "v2")
        XCTAssertEqual(machine.readCount, 2)

        // The newer read answers first; the older one's late frame is ignored.
        machine.send(try approvalEvent("approval-new"), to: row, read: 1)
        await eventually("the newer approval") { loader.entry(for: row)?.prompt != nil }
        machine.send(try approvalEvent("approval-old"), to: row, read: 0)
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertEqual(try loadedApproval(loader, row).approvalId, "approval-new")
        XCTAssertTrue(machine.terminated.contains(row), "The older read was left open")
    }

    func testTheSameVersionAppearingAgainDoesntReadAgain() async throws {
        let machine = Machine(access: full)
        let loader = AidenPendingPromptLoader(source: machine.source)
        let row = id("chat-1")
        loader.appear(row, key: "v1")
        loader.appear(row, key: "v1")
        XCTAssertEqual(machine.readCount, 1)
        machine.send(try approvalEvent(), to: row)
        await eventually("the approval") { loader.entry(for: row)?.prompt != nil }
        loader.disappear(row)
        loader.appear(row, key: "v1")
        XCTAssertEqual(machine.readCount, 1, "A card scrolled back on screen read its run again")
    }

    func testACardLeavingTheScreenStopsItsRead() async {
        let machine = Machine(access: full)
        let loader = AidenPendingPromptLoader(source: machine.source)
        let row = id("chat-1")
        loader.appear(row, key: "v1")
        loader.disappear(row)
        await eventually("the read to stop") { machine.terminated.contains(row) }
        XCTAssertNil(loader.entry(for: row), "A card that never read anything kept its skeleton")

        loader.appear(row, key: "v1")
        XCTAssertEqual(machine.readCount, 2, "Coming back on screen didn't read again")
    }

    func testAtMostThreeReadsRunAtOnceAndTheRestWaitTheirTurn() async throws {
        let machine = Machine(access: full)
        let loader = AidenPendingPromptLoader(source: machine.source)
        let rows = (1...5).map { id("chat-\($0)") }
        for row in rows { loader.appear(row, key: "v1") }
        XCTAssertEqual(machine.readCount, AidenPendingPromptLoader.maxConcurrentReads)
        XCTAssertTrue(rows.allSatisfy { loader.entry(for: $0) == .loading }, "A waiting card has no skeleton")

        machine.send(try approvalEvent(), to: rows[0])
        await eventually("the fourth read") { machine.readCount == 4 }
        loader.disappear(rows[1])
        await eventually("the fifth read") { machine.readCount == 5 }
    }

    func testRowsThatLeaveTheListTakeTheirCardsWithThem() async throws {
        let machine = Machine(access: full)
        let loader = AidenPendingPromptLoader(source: machine.source)
        let kept = id("kept"), gone = id("gone")
        loader.appear(kept, key: "v1")
        loader.appear(gone, key: "v1")
        loader.retain([kept])
        XCTAssertNil(loader.entry(for: gone))
        XCTAssertEqual(loader.entry(for: kept), .loading)
        await eventually("the gone row's read to stop") { machine.terminated.contains(gone) }
    }

    // MARK: Answering

    func testAnAnswerShowsAtOnceAndStaysOnceTheMachineTakesIt() async throws {
        let machine = Machine(access: full)
        let loader = AidenPendingPromptLoader(source: machine.source)
        let row = id("chat-1")
        loader.appear(row, key: "v1")
        machine.send(try approvalEvent(), to: row)
        await eventually("the approval") { loader.entry(for: row)?.prompt != nil }
        let always = try XCTUnwrap(try loadedApproval(loader, row).choices.first { $0.scope == .always })

        loader.answer(row, choice: always)
        guard case .answering(_, let line) = loader.entry(for: row) else {
            return XCTFail("The card didn't read as answered at once: \(String(describing: loader.entry(for: row)))")
        }
        XCTAssertEqual(line, "Always allowed in this workspace")
        await eventually("the answer to go out") { machine.approvals.count == 1 }
        XCTAssertEqual(machine.approvals.first?.1.scope, .always)
        XCTAssertEqual(machine.approvals.first?.1.decision, .allow)

        // A second tap while the first is out sends nothing.
        loader.answer(row, choice: always)
        try await Task.sleep(for: .milliseconds(20))
        XCTAssertEqual(machine.approvals.count, 1)

        XCTAssertEqual(loader.answeredIDs, [row], "The row still counted as needing the person while its answer was out")
        XCTAssertEqual(loader.answeredVersions, [row: "v1"], "The answer lost the row version it was for")
        machine.settleAnswer()
        await eventually("the answer to land") { loader.entry(for: row) == .answered("Always allowed in this workspace") }
        XCTAssertNil(loader.failures[row])
        XCTAssertEqual(loader.answeredIDs, [row])
        XCTAssertEqual(machine.refreshed, [row], "The row's machine wasn't read again once the answer landed")
        await eventually("the Live Activity update") { !machine.settlements.isEmpty }
        XCTAssertEqual(machine.settlements, [.approval(approvalID: "approval-1", decision: .allow)],
                       "The Live Activity kept asking after the card answered")
    }

    func testAnAnswerCountsForTheVersionItsPromptWasReadForAndANewPromptReplacesIt() async throws {
        let machine = Machine(access: full)
        let loader = AidenPendingPromptLoader(source: machine.source)
        let row = id("chat-1")
        loader.appear(row, key: "v1")
        machine.send(try approvalEvent(), to: row)
        await eventually("the approval") { loader.entry(for: row)?.prompt != nil }
        // The machine lists a newer version while the card still shows v1's
        // prompt: an answer now was for v1, not for whatever v2 asks.
        loader.disappear(row)
        loader.appear(row, key: "v2")
        let once = try XCTUnwrap(try loadedApproval(loader, row).choices.last)
        loader.answer(row, choice: once)
        XCTAssertEqual(loader.answeredVersions, [row: "v1"])
        await eventually("the answer to go out") { machine.answersOut == 1 }
        machine.settleAnswer()
        await eventually("the answer to land") { loader.entry(for: row) == .answered("Allowed once") }

        // v2 is read once the answer lands, and asks a second approval.
        await eventually("v2's read") { machine.readCount == 3 }
        machine.send(try approvalEvent("approval-2"), to: row)
        await eventually("the second approval") { loader.entry(for: row)?.prompt != nil }
        XCTAssertTrue(loader.answeredVersions.isEmpty, "The second approval still counted as answered")
        XCTAssertEqual(try loadedApproval(loader, row).approvalId, "approval-2")
    }

    func testAnAnswerTheMachineRefusesPutsThePromptBackWithWhy() async throws {
        let machine = Machine(access: full)
        let loader = AidenPendingPromptLoader(source: machine.source)
        let row = id("chat-1")
        loader.appear(row, key: "v1")
        machine.send(try approvalEvent(), to: row)
        await eventually("the approval") { loader.entry(for: row)?.prompt != nil }
        let before = loader.entry(for: row)
        let once = try XCTUnwrap(try loadedApproval(loader, row).choices.last)

        loader.answer(row, choice: once)
        await eventually("the answer to go out") { machine.answersOut == 1 }
        machine.settleAnswer(with: try serverError(500, code: "internal_error"))

        await eventually("the rollback") { loader.entry(for: row) == before }
        XCTAssertNotNil(loader.failures[row], "The card came back without saying why")
        XCTAssertTrue(loader.answeredIDs.isEmpty, "A refused answer still counted as handled")
        XCTAssertTrue(machine.refreshed.isEmpty)
        XCTAssertTrue(machine.settlements.isEmpty, "A refused answer cleared the Live Activity")

        // Trying again clears the old failure while it's out.
        loader.answer(row, choice: once)
        XCTAssertNil(loader.failures[row])
        await eventually("the retry to go out") { machine.approvals.count == 2 }
    }

    func testSomeoneElseAnsweringFirstLeavesTheCardAnsweredWithTheirAnswer() async throws {
        let machine = Machine(access: full)
        let loader = AidenPendingPromptLoader(source: machine.source)
        let row = id("chat-1")
        loader.appear(row, key: "v1")
        machine.send(try approvalEvent(), to: row)
        await eventually("the approval") { loader.entry(for: row)?.prompt != nil }

        loader.answer(row, choice: try XCTUnwrap(try loadedApproval(loader, row).choices.last))
        await eventually("the answer to go out") { machine.answersOut == 1 }
        machine.settleAnswer(with: try serverError(409, code: "approval_resolved", details: #","details":{"decision":"deny"}"#))

        await eventually("the loser notice") {
            if case .answered = loader.entry(for: row) { return true }
            return false
        }
        XCTAssertNotEqual(loader.entry(for: row), .answered("Allowed once"), "It claimed this phone's answer won")
        XCTAssertNil(loader.failures[row])
        await eventually("the Live Activity update") { !machine.settlements.isEmpty }
        XCTAssertEqual(machine.settlements, [.approval(approvalID: "approval-1", decision: .deny)],
                       "The Live Activity didn't show the winning answer")
    }

    func testAQuickReplySendsThatOptionAndShowsItAsTheAnswer() async throws {
        let machine = Machine(access: full)
        let loader = AidenPendingPromptLoader(source: machine.source)
        let row = id("chat-1")
        loader.appear(row, key: "v1")
        machine.send(try questionEvent(), to: row)
        await eventually("the question") { loader.entry(for: row)?.prompt != nil }
        guard case .loaded(.question(let prompt)) = loader.entry(for: row) else { return XCTFail("No question") }
        let aisle = try XCTUnwrap(prompt.replies.first { $0.text == "Aisle" })

        loader.reply(row, with: aisle)
        guard case .answering(_, let line) = loader.entry(for: row) else { return XCTFail("Not answered at once") }
        XCTAssertTrue(line.contains("Aisle"), line)
        await eventually("the reply to go out") { machine.replies.count == 1 }
        XCTAssertEqual(machine.replies.first?.1.answer, "Aisle")
        machine.settleAnswer()
        await eventually("the reply to land") {
            if case .answered = loader.entry(for: row) { return true }
            return false
        }
        await eventually("the Live Activity update") { !machine.settlements.isEmpty }
        XCTAssertEqual(machine.settlements, [.question(landed: true)])
    }

    func testAnAnswerForAChoiceTheCardNeverOfferedSendsNothing() async throws {
        let machine = Machine(access: full)
        let loader = AidenPendingPromptLoader(source: machine.source)
        let row = id("chat-1")
        let forged = AidenPendingPromptChoice(label: "Always", decision: .allow, scope: .always, answered: "x", detail: nil)
        loader.answer(row, choice: forged)
        XCTAssertNil(loader.entry(for: row), "An answer before the prompt was read")

        loader.appear(row, key: "v1")
        machine.send(try questionEvent(), to: row)
        await eventually("the question") { loader.entry(for: row)?.prompt != nil }
        loader.answer(row, choice: forged)
        try await Task.sleep(for: .milliseconds(20))
        XCTAssertTrue(machine.approvals.isEmpty, "An approval answer went to a question")
    }

    func testARowThatChangesWhileItsAnswerIsOutIsReadAgainOnceItLands() async throws {
        let machine = Machine(access: full)
        let loader = AidenPendingPromptLoader(source: machine.source)
        let row = id("chat-1")
        loader.appear(row, key: "v1")
        machine.send(try approvalEvent(), to: row)
        await eventually("the approval") { loader.entry(for: row)?.prompt != nil }
        loader.answer(row, choice: try XCTUnwrap(try loadedApproval(loader, row).choices.last))
        await eventually("the answer to go out") { machine.answersOut == 1 }

        loader.appear(row, key: "v2")
        XCTAssertEqual(machine.readCount, 1, "A read went out over an answer in flight")
        machine.settleAnswer()
        await eventually("the newer version's read") { machine.readCount == 2 }

        machine.send(try approvalEvent("approval-2", runId: "run-2"), to: row)
        await eventually("the next approval") { loader.entry(for: row)?.prompt != nil }
        XCTAssertEqual(try loadedApproval(loader, row).approvalId, "approval-2")
    }

    func testAnAnswerTappedWhileTheRowIsBeingReadAgainReadsThatVersionOnceItLands() async throws {
        let machine = Machine(access: full)
        let loader = AidenPendingPromptLoader(source: machine.source, settleDelay: .milliseconds(40))
        let row = id("chat-1")
        loader.appear(row, key: "v1")
        machine.send(try approvalEvent(), to: row)
        await eventually("the approval") { loader.entry(for: row)?.prompt != nil }

        // The row changes and its read goes out; the person answers the card
        // still on screen before that read comes back.
        loader.appear(row, key: "v2")
        XCTAssertEqual(machine.readCount, 2)
        loader.answer(row, choice: try XCTUnwrap(try loadedApproval(loader, row).choices.last))
        await eventually("the answer to go out") { machine.answersOut == 1 }
        machine.settleAnswer()
        await eventually("v2 to be read again") { machine.readCount == 3 }

        machine.send(try approvalEvent("approval-2", runId: "run-2"), to: row)
        await eventually("the next approval") { loader.entry(for: row)?.prompt != nil }
        XCTAssertEqual(try loadedApproval(loader, row).approvalId, "approval-2")
    }

    func testARowThatChangesWhileARetiredAnswerIsOutIsStillReadOnceItLands() async throws {
        let machine = Machine(access: full)
        let loader = AidenPendingPromptLoader(source: machine.source, settleDelay: .milliseconds(40))
        let row = id("chat-1")
        loader.appear(row, key: "v1")
        machine.send(try approvalEvent(), to: row)
        await eventually("the approval") { loader.entry(for: row)?.prompt != nil }
        loader.answer(row, choice: try XCTUnwrap(try loadedApproval(loader, row).choices.last))
        await eventually("the answer to go out") { machine.answersOut == 1 }

        // The row leaves and comes back while the answer is out, so the card
        // no longer waits on it; a newer version is seen meanwhile.
        loader.retain([])
        loader.appear(row, key: "v2")
        loader.appear(row, key: "v3")
        machine.settleAnswer()
        await eventually("the newest version's read") { machine.readCount == 2 }
        machine.send(try approvalEvent("approval-2", runId: "run-2"), to: row)
        await eventually("the card to leave its skeleton") { loader.entry(for: row)?.prompt != nil }
    }

    func testAnAnswerStoppedOnItsWayPutsThePromptBackWithoutSayingSo() async throws {
        let machine = Machine(access: full)
        let loader = AidenPendingPromptLoader(source: machine.source)
        let row = id("chat-1")
        loader.appear(row, key: "v1")
        machine.send(try approvalEvent(), to: row)
        await eventually("the approval") { loader.entry(for: row)?.prompt != nil }
        let before = loader.entry(for: row)
        loader.answer(row, choice: try XCTUnwrap(try loadedApproval(loader, row).choices.last))
        await eventually("the answer to go out") { machine.answersOut == 1 }

        machine.settleAnswer(with: URLError(.cancelled))
        await eventually("the prompt to come back") { loader.entry(for: row) == before }
        XCTAssertNil(loader.failures[row])
        XCTAssertTrue(loader.answeredVersions.isEmpty)
    }

    func testAMachineOutOfReachWhenItsTurnComesLeavesTheRowPlainAndReadsItLater() async throws {
        let machine = Machine(access: full)
        let loader = AidenPendingPromptLoader(source: machine.source)
        let rows = (1...4).map { id("chat-\($0)") }
        for row in rows { loader.appear(row, key: "v1") }
        XCTAssertEqual(machine.readCount, 3)

        machine.access = .none
        loader.disappear(rows[0])
        XCTAssertNil(loader.entry(for: rows[3]), "Its skeleton waits on a read that isn't coming")
        XCTAssertEqual(machine.readCount, 3)

        machine.access = full
        loader.appear(rows[3], key: "v1")
        XCTAssertEqual(loader.entry(for: rows[3]), .loading)
        XCTAssertEqual(machine.readCount, 4)
    }

    func testLeavingTheListStopsReadsAndKeepsPrompts() async throws {
        let machine = Machine(access: full)
        let loader = AidenPendingPromptLoader(source: machine.source)
        let rows = (1...5).map { id("chat-\($0)") }
        for row in rows { loader.appear(row, key: "v1") }
        machine.send(try approvalEvent(), to: rows[0])
        await eventually("the approval") { loader.entry(for: rows[0])?.prompt != nil }

        loader.stopReading()

        XCTAssertNotNil(loader.entry(for: rows[0])?.prompt)
        for row in rows.dropFirst() { XCTAssertNil(loader.entry(for: row)) }
        let reads = machine.readCount
        loader.appear(rows[0], key: "v1")
        XCTAssertEqual(machine.readCount, reads, "A prompt already read isn't read again")
        loader.appear(rows[1], key: "v1")
        XCTAssertEqual(machine.readCount, reads + 1)
    }

    /// A row can leave the list while its answer is out, as when the machine
    /// drops for a moment. The machine still took the answer.
    func testAnAnswerThatLandsAfterItsRowLeftStillCounts() async throws {
        let machine = Machine(access: full)
        let loader = AidenPendingPromptLoader(source: machine.source)
        let row = id("chat-1"), lost = id("chat-2")
        for row in [row, lost] {
            loader.appear(row, key: "v1")
            machine.send(try approvalEvent(), to: row)
            await eventually("the approval") { loader.entry(for: row)?.prompt != nil }
            loader.answer(row, choice: try XCTUnwrap(try loadedApproval(loader, row).choices.last))
        }
        await eventually("the answers to go out") { machine.answersOut == 2 }

        loader.retain([])
        XCTAssertNil(loader.entry(for: row))
        machine.settleAnswer()
        machine.settleAnswer(with: try serverError(409, code: "approval_resolved", details: #","details":{"decision":"deny"}"#))

        await eventually("both Live Activities to hear of it") { machine.settlements.count == 2 }
        XCTAssertEqual(machine.settlements, [
            .approval(approvalID: "approval-1", decision: .allow),
            .approval(approvalID: "approval-1", decision: .deny),
        ])
        XCTAssertEqual(machine.refreshed, [row, lost], "The rows' machine wasn't read again")
        XCTAssertNil(loader.entry(for: row), "A row that left got a card back")
        XCTAssertTrue(loader.failures.isEmpty)
    }

    /// A read that failed or ran out of time says nothing of the run, so the
    /// row reads it again the next time it shows.
    func testAReadThatFailedIsTriedAgainWhenTheRowShowsAgain() async throws {
        let machine = Machine(access: full)
        let loader = AidenPendingPromptLoader(
            source: machine.source, readTimeout: .milliseconds(80), settleDelay: .milliseconds(20), retryDelay: .milliseconds(20)
        )
        let row = id("chat-1")
        loader.appear(row, key: "v1")
        await eventually("the read to run out of time") { loader.entry(for: row) == .unavailable }

        try await Task.sleep(for: .milliseconds(100))
        loader.appear(row, key: "v1")
        XCTAssertEqual(machine.readCount, 2, "One timeout hid the prompt until the row changed")
        machine.send(try approvalEvent(), to: row)
        await eventually("the approval") { loader.entry(for: row)?.prompt != nil }

        // A run that answered and has nothing open isn't asked again.
        let idle = id("chat-2")
        loader.appear(idle, key: "v1")
        machine.send(try endedEvent(), to: idle)
        await eventually("the run's end") { loader.entry(for: idle) == .unavailable }
        loader.appear(idle, key: "v1")
        XCTAssertEqual(machine.readCount, 3)
    }

    private struct PromptList: View {
        let id: AidenHostObjectID
        let revision: String
        let loader: AidenPendingPromptLoader

        var body: some View {
            let now = Date(timeIntervalSince1970: 1_793_000_000)
            let summary = AidenChatSummary(
                id: id.objectId, workspaceId: "alpha", title: "Chat", titlePending: false,
                createdAt: now, updatedAt: now, revision: revision, activity: .active,
                rowState: .needsApproval, unread: false, lastRunFailed: false, inbox: AidenChatInboxSignals()
            )
            let row = AidenUnifiedInboxRow(
                id: id, content: .chat(summary, .hidden(now)), isOnline: true, isPinned: false, workspaceName: nil,
                offer: AidenInboxRowOffer(markRead: false, done: false, snooze: false, alsoMarkRead: false)
            )
            List {
                AidenInboxPromptRow(row: row, summary: summary, loader: loader, open: {}) { Text("Plain") }
            }
            .environment(AidenHapticCenter())
        }
    }

    /// The card gives way to the plain row when its read fails. That is one row
    /// changing its look, not a row coming back on screen.
    func testARowThatStaysOnScreenReadsAFailingRunOnce() async throws {
        let machine = Machine(access: full)
        machine.supportsPromptSnapshot = true
        let loader = AidenPendingPromptLoader(source: machine.source)
        let row = id("chat-1")
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        let page = UIHostingController(rootView: PromptList(id: row, revision: "r1", loader: loader))
        window.rootViewController = page
        window.makeKeyAndVisible()
        defer {
            window.isHidden = true
            window.rootViewController = nil
        }

        await eventually("the read to fail", timeout: 20) { loader.entry(for: row) == .unavailable }
        try await Task.sleep(for: .seconds(1))
        XCTAssertEqual(machine.snapshotRequests.count, 1, "The row kept asking")
        XCTAssertEqual(loader.entry(for: row), .unavailable)

        // A new version brings the card back.
        machine.supportsPromptSnapshot = false
        page.rootView = PromptList(id: row, revision: "r2", loader: loader)
        await eventually("the new version's read", timeout: 20) { machine.readCount > 0 }
        try await Task.sleep(for: .milliseconds(500))
        machine.send(try approvalEvent(), to: row)
        await eventually("the approval", timeout: 5) { loader.entry(for: row)?.prompt != nil }
    }

    /// A connection that closes stops its requests without the card asking.
    func testAReadStoppedByItsConnectionGivesItsTurnBack() async throws {
        let machine = Machine(access: full)
        machine.supportsPromptSnapshot = true
        let loader = AidenPendingPromptLoader(source: machine.source)
        let rows = (1...4).map { id("chat-\($0)") }
        for _ in 1...3 { machine.queueSnapshot(.failure(URLError(.cancelled))) }
        for row in rows { loader.appear(row, key: "v1") }

        await eventually("the fourth row's turn") { machine.snapshotRequests.contains(rows[3]) }
        XCTAssertEqual(loader.entry(for: rows[0]), .unavailable, "The card kept its skeleton")
    }

    func testAnAnsweredCardKeepsSayingSoWhenTheRunHasNothingLeftOpen() async throws {
        let machine = Machine(access: full)
        let loader = AidenPendingPromptLoader(source: machine.source, settleDelay: .milliseconds(40))
        let row = id("chat-1")
        loader.appear(row, key: "v1")
        machine.send(try approvalEvent(), to: row)
        await eventually("the approval") { loader.entry(for: row)?.prompt != nil }
        loader.answer(row, choice: try XCTUnwrap(try loadedApproval(loader, row).choices.last))
        await eventually("the answer to go out") { machine.answersOut == 1 }
        machine.settleAnswer()
        await eventually("the answer to land") {
            if case .answered = loader.entry(for: row) { return true }
            return false
        }
        let answered = loader.entry(for: row)

        // The answer moves the row on; its new version reads a run with
        // nothing open, and the card keeps its answer until the row leaves.
        loader.appear(row, key: "v2")
        XCTAssertEqual(loader.entry(for: row), answered, "The answer flashed back to a skeleton")
        machine.send(try approvalEvent(), to: row)
        machine.send(try approvalResolvedEvent("approval-1"), to: row)
        await eventually("the read to close") { machine.terminated.contains(row) }
        XCTAssertEqual(loader.entry(for: row), answered)
        XCTAssertEqual(loader.answeredIDs, [row])
    }

    // MARK: Contract revision 74 (direct prompt snapshot vs SSE fallback)

    private func decodeSnapshot(
        chatId: String = "chat-1",
        runId: String? = "run-1",
        state: String? = "needs_approval",
        approvals: [[String: Any]] = [],
        questions: [[String: Any]] = []
    ) throws -> AidenCurrentRunPendingPrompt {
        let body: [String: Any] = [
            "protocolVersion": 1,
            "chatId": chatId,
            "runId": runId as Any,
            "state": state as Any,
            "approvals": approvals,
            "questions": questions,
        ]
        return try AidenRemoteJSONDecoder.decode(
            AidenCurrentRunPendingPrompt.self,
            from: JSONSerialization.data(withJSONObject: body)
        )
    }

    func testDirectPromptSnapshotLoadsApprovalAndQuestionWithoutSSEOrSettleDelay() async throws {
        let machine = Machine(access: full)
        machine.supportsPromptSnapshot = true
        // Use a long settleDelay so any accidental SSE path would time out.
        let loader = AidenPendingPromptLoader(
            source: machine.source,
            readTimeout: .seconds(2),
            settleDelay: .seconds(10)
        )

        let approvalRow = id("chat-approval")
        let questionRow = id("chat-question")
        machine.queueSnapshot(.success(try decodeSnapshot(
            chatId: "chat-approval",
            runId: "run-73",
            state: "needs_approval",
            approvals: [AidenDemoInboxPrompts.approvalPayload(approvalId: "approval-73")]
        )))
        machine.queueSnapshot(.success(try decodeSnapshot(
            chatId: "chat-question",
            runId: "run-74",
            state: "needs_input",
            questions: [AidenDemoInboxPrompts.questionPayload(promptId: "prompt-74")]
        )))

        loader.appear(approvalRow, key: "v1")
        loader.appear(questionRow, key: "v1")
        await eventually("both direct snapshots") {
            loader.entry(for: approvalRow)?.prompt != nil && loader.entry(for: questionRow)?.prompt != nil
        }

        XCTAssertEqual(machine.readCount, 0, "Rev 73 snapshot path must open ZERO SSE streams.")
        XCTAssertEqual(machine.snapshotRequests, [approvalRow, questionRow])

        let approval = try loadedApproval(loader, approvalRow)
        XCTAssertEqual(approval.runId, "run-73")
        XCTAssertEqual(approval.approvalId, "approval-73")
        XCTAssertEqual(approval.command, AidenDemoInboxPrompts.command)
        XCTAssertEqual(approval.choices.map(\.decision), [.deny, .allow, .allow])

        guard case .loaded(.question(let question)) = loader.entry(for: questionRow) else {
            return XCTFail("Expected loaded question prompt")
        }
        XCTAssertEqual(question.runId, "run-74")
        XCTAssertEqual(question.promptId, "prompt-74")
        XCTAssertFalse(question.replies.isEmpty)
    }

    func testDirectPromptSnapshotIdleKeepsPlainRowAndPreservesAnsweredCard() async throws {
        let machine = Machine(access: full)
        machine.supportsPromptSnapshot = true
        let loader = AidenPendingPromptLoader(source: machine.source, settleDelay: .seconds(10))
        let row = id("chat-idle")
        machine.queueSnapshot(.success(try decodeSnapshot(
            chatId: "chat-idle",
            runId: nil,
            state: nil,
            approvals: [],
            questions: []
        )))

        loader.appear(row, key: "v1")
        await eventually("idle snapshot settles") { loader.entry(for: row) == .unavailable }
        XCTAssertEqual(machine.readCount, 0)
        XCTAssertFalse(loader.showsCard(for: row))

        // Answer a loaded card, then receive an idle snapshot for v2: card stays answered.
        let answeredRow = id("chat-answered")
        machine.queueSnapshot(.success(try decodeSnapshot(
            chatId: "chat-answered",
            runId: "run-1",
            state: "needs_approval",
            approvals: [AidenDemoInboxPrompts.approvalPayload(approvalId: "approval-1")]
        )))
        machine.queueSnapshot(.success(try decodeSnapshot(
            chatId: "chat-answered",
            runId: nil,
            state: nil,
            approvals: [],
            questions: []
        )))
        loader.appear(answeredRow, key: "v1")
        await eventually("approval loaded") { loader.entry(for: answeredRow)?.prompt != nil }
        loader.answer(answeredRow, choice: try XCTUnwrap(try loadedApproval(loader, answeredRow).choices.last))
        await eventually("answer in flight") { machine.answersOut == 1 }
        machine.settleAnswer()
        await eventually("answer landed") {
            if case .answered = loader.entry(for: answeredRow) { return true }
            return false
        }
        let answered = loader.entry(for: answeredRow)
        loader.appear(answeredRow, key: "v2")
        await eventually("second snapshot") { machine.snapshotRequests.count == 3 }
        try await Task.sleep(for: .milliseconds(30))
        XCTAssertEqual(loader.entry(for: answeredRow), answered)
        XCTAssertEqual(machine.readCount, 0)
    }

    func testHostWithoutRunsPromptSnapshotFallsBackToSSEEvents() async throws {
        let machine = Machine(access: full)
        machine.supportsPromptSnapshot = false
        let loader = AidenPendingPromptLoader(source: machine.source, settleDelay: .milliseconds(40))
        let row = id("chat-legacy")

        loader.appear(row, key: "v1")
        XCTAssertEqual(machine.snapshotRequests.count, 0)
        XCTAssertEqual(machine.readCount, 1)
        machine.send(try approvalEvent("approval-legacy", runId: "run-legacy"), to: row)
        await eventually("legacy SSE approval") { loader.entry(for: row)?.prompt != nil }
        XCTAssertEqual(try loadedApproval(loader, row).approvalId, "approval-legacy")
    }

    func testDirectPromptSnapshotHTTP413FallsBackToSSEEvents() async throws {
        let machine = Machine(access: full)
        machine.supportsPromptSnapshot = true
        machine.queueSnapshot(.failure(AidenRemoteClientError.unexpectedStatus(413)))
        let loader = AidenPendingPromptLoader(source: machine.source, settleDelay: .milliseconds(40))
        let row = id("chat-oversized")

        loader.appear(row, key: "v1")
        await eventually("SSE fallback after HTTP 413") { machine.readCount == 1 }
        XCTAssertEqual(machine.snapshotRequests, [row])
        machine.send(try approvalEvent("approval-413", runId: "run-413"), to: row)
        await eventually("approval loaded over SSE fallback") { loader.entry(for: row)?.prompt != nil }
        XCTAssertEqual(try loadedApproval(loader, row).approvalId, "approval-413")
    }

    func testAPromptCardMovesEachStateOneWay() {
        typealias Machine = AidenPromptCardMachine
        func machine(after events: Machine.Event...) -> Machine {
            var machine = Machine()
            for event in events { _ = machine.handle(event) }
            return machine
        }
        let idle = machine(), queued = machine(after: .appeared("v1"))
        let reading = machine(after: .appeared("v1"), .turnCame(1))
        let read = machine(after: .appeared("v1"), .turnCame(1), .readEnded(1, .prompt(nil)))
        let failed = machine(after: .appeared("v1"), .turnCame(1), .readEnded(1, .nothing))
        let answering = machine(after: .appeared("v1"), .turnCame(1), .readEnded(1, .prompt(nil)), .answerSent)
        let answeringThenReads = machine(after: .appeared("v1"), .turnCame(1), .answerSent)
        let unlisted = machine(after: .answerSent, .leftTheList)
        let back = machine(after: .answerSent, .leftTheList, .appeared("v2"))
        XCTAssertEqual(idle.state, .idle(read: nil))
        XCTAssertEqual(queued.state, .queued("v1"))
        XCTAssertEqual(reading.state, .reading("v1", 1))
        XCTAssertEqual(read.state, .idle(read: "v1"))
        XCTAssertEqual(failed.state, .failed("v1", 1))
        XCTAssertEqual(answering.state, .answering(read: "v1", next: nil))
        XCTAssertEqual(answeringThenReads.state, .answering(read: nil, next: "v1"))
        XCTAssertEqual(unlisted.state, .answeringUnlisted(next: nil))
        XCTAssertEqual(back.state, .answeringUnlisted(next: "v2"))

        let moves: [(Machine, Machine.Event, Machine.State, [Machine.Effect])] = [
            (idle, .appeared("v1"), .queued("v1"), [.showLoading, .queue]),
            (idle, .disappeared, .idle(read: nil), []),
            (idle, .leftTheList, .idle(read: nil), []),
            (idle, .answerSent, .answering(read: nil, next: nil), []),
            (read, .appeared("v1"), .idle(read: "v1"), []),
            (read, .appeared("v2"), .queued("v2"), [.showLoading, .queue]),
            (read, .disappeared, .idle(read: "v1"), []),
            (read, .leftTheList, .idle(read: nil), []),
            (queued, .appeared("v1"), .queued("v1"), []),
            (queued, .appeared("v2"), .queued("v2"), [.stopRead, .showLoading, .queue]),
            (queued, .disappeared, .idle(read: nil), [.stopRead, .hideLoading]),
            (queued, .leftTheList, .idle(read: nil), [.stopRead]),
            (queued, .turnCame(2), .reading("v1", 2), []),
            (queued, .answerSent, .answering(read: nil, next: "v1"), [.stopRead]),
            (reading, .appeared("v1"), .reading("v1", 1), []),
            (reading, .appeared("v2"), .queued("v2"), [.stopRead, .showLoading, .queue]),
            (reading, .disappeared, .idle(read: nil), [.stopRead, .hideLoading]),
            (reading, .leftTheList, .idle(read: nil), [.stopRead]),
            (reading, .unreachable(1), .idle(read: nil), [.stopRead, .hideLoading]),
            (reading, .failedToOpen(1), .idle(read: nil), [.stopRead, .show(nil, version: nil)]),
            (reading, .readEnded(1, .prompt(nil)), .idle(read: "v1"), [.stopRead, .show(nil, version: "v1")]),
            (reading, .readEnded(1, .nothing), .failed("v1", 1), [.stopRead, .show(nil, version: "v1"), .rest(1)]),
            (reading, .readEnded(1, .cancelled), .failed("v1", 1), [.stopRead, .show(nil, version: "v1"), .rest(1)]),
            (reading, .answerSent, .answering(read: nil, next: "v1"), [.stopRead]),
            (failed, .appeared("v1"), .failed("v1", 1), []),
            (failed, .appeared("v2"), .queued("v2"), [.showLoading, .queue]),
            (failed, .disappeared, .failed("v1", 1), []),
            (failed, .leftTheList, .idle(read: nil), []),
            (failed, .rested(1), .idle(read: nil), []),
            (failed, .answerSent, .answering(read: nil, next: nil), []),
            (answering, .appeared("v1"), .answering(read: "v1", next: nil), []),
            (answering, .appeared("v2"), .answering(read: "v1", next: "v2"), []),
            (answering, .disappeared, .answering(read: "v1", next: nil), []),
            (answering, .leftTheList, .answeringUnlisted(next: nil), []),
            (answering, .answerEnded, .idle(read: "v1"), []),
            (answeringThenReads, .answerEnded, .queued("v1"), [.showLoading, .queue]),
            (unlisted, .appeared("v2"), .answeringUnlisted(next: "v2"), []),
            (unlisted, .disappeared, .answeringUnlisted(next: nil), []),
            (unlisted, .answerEnded, .idle(read: nil), []),
            (back, .leftTheList, .answeringUnlisted(next: nil), []),
            (back, .answerEnded, .queued("v2"), [.showLoading, .queue]),
        ]
        for (from, event, state, effects) in moves {
            var machine = from
            XCTAssertEqual(machine.handle(event), effects, "\(event) in \(from.state)")
            XCTAssertEqual(machine.state, state, "\(event) in \(from.state)")
        }

        _ = AidenMachineTrace.take(from: Machine.self)
        for from in [idle, read, queued, reading, failed, answering, unlisted] {
            for event in [Machine.Event.unreachable(9), .failedToOpen(9), .readEnded(9, .nothing), .rested(9)] {
                var machine = from
                XCTAssertEqual(machine.handle(event), [], "\(event) in \(from.state)")
                XCTAssertEqual(machine, from, "A read that was stopped changed \(from.state)")
            }
            XCTAssertFalse(from.isReading(9))
        }
        XCTAssertEqual(AidenMachineTrace.take(from: Machine.self), [])

        let refused: [(Machine, [Machine.Event])] = [
            (idle, [.turnCame(2), .answerEnded]), (queued, [.answerEnded]), (reading, [.turnCame(2), .answerEnded]),
            (failed, [.turnCame(2), .answerEnded]),
            (answering, [.turnCame(2), .answerSent]), (unlisted, [.turnCame(2), .answerSent]),
        ]
        for (from, events) in refused {
            for event in events {
                var machine = from
                XCTAssertEqual(machine.handle(event), [], "\(event) in \(from.state)")
                XCTAssertEqual(machine, from)
                XCTAssertEqual(AidenMachineTrace.take(from: Machine.self).count, 1, "\(event) in \(from.state)")
            }
        }
    }

    func testAnsweringAndRollbackPlayExpectedHaptics() async throws {
        let machine = Machine(access: full)
        let loader = AidenPendingPromptLoader(source: machine.source, settleDelay: .milliseconds(10))
        var played: [(AidenHapticEvent, String?)] = []
        loader.onHaptic = { event, key in played.append((event, key)) }

        let chatA = id("chat-allow")
        loader.appear(chatA, key: "v1")
        await eventually("stream opened") { machine.readCount == 1 }
        machine.send(try approvalEvent("a1"), to: chatA)
        await eventually("approval loaded") {
            if case .loaded(.approval) = loader.entry(for: chatA) { return true }
            return false
        }
        guard case .loaded(.approval(let promptA)) = loader.entry(for: chatA),
              let allow = promptA.choices.first(where: { $0.decision == .allow }),
              let deny = promptA.choices.first(where: { $0.decision == .deny }) else {
            return XCTFail("Missing approval choices")
        }

        // Allow does NOT fire before settlement; refusal rolls back and plays .error.
        loader.answer(chatA, choice: allow)
        XCTAssertTrue(played.isEmpty, "Haptic must not fire before authoritative settlement")
        await eventually("answer 1 in flight") { machine.answersOut == 1 }
        machine.settleAnswer(with: URLError(.networkConnectionLost))
        await eventually("rolled back 1") { loader.failures[chatA] != nil }
        XCTAssertEqual(played.map(\.0), [.error])
        XCTAssertEqual(played.last?.1, "prompt-error:\(chatA.storageKey):v1:1")

        // Retry Allow -> fail again gets a distinct attempt dedupe key so the second .error isn't silenced.
        loader.answer(chatA, choice: allow)
        await eventually("answer 2 in flight") { machine.answersOut == 1 }
        machine.settleAnswer(with: URLError(.timedOut))
        await eventually("rolled back 2") { played.count == 2 }
        XCTAssertEqual(played.map(\.0), [.error, .error])
        XCTAssertEqual(played.last?.1, "prompt-error:\(chatA.storageKey):v1:2")
        XCTAssertNotEqual(played[0].1, played[1].1)

        // Deny settles -> .soft fires on authoritative settlement with storageKey + attempt.
        loader.answer(chatA, choice: deny)
        await eventually("deny in flight") { machine.answersOut == 1 }
        XCTAssertEqual(played.count, 2, "Deny haptic must wait for settlement")
        machine.settleAnswer()
        await eventually("deny settled") {
            if case .answered = loader.entry(for: chatA) { return true }
            return false
        }
        XCTAssertEqual(played.map(\.0), [.error, .error, .soft])
        XCTAssertEqual(played.last?.1, "prompt-answer:\(chatA.storageKey):v1:3")

        // Another paired Mac with the same chat objectId and version uses its own storageKey (no collision)
        // and Allow settling plays .success.
        let otherMacChat = AidenHostObjectID(instanceId: "laptop", deviceId: "phone", objectId: "chat-allow")
        loader.appear(otherMacChat, key: "v1")
        await eventually("other mac stream opened") { machine.readCount == 2 }
        machine.send(try approvalEvent("a1"), to: otherMacChat)
        await eventually("other mac approval loaded") {
            if case .loaded(.approval) = loader.entry(for: otherMacChat) { return true }
            return false
        }
        guard case .loaded(.approval(let promptOther)) = loader.entry(for: otherMacChat),
              let allowOther = promptOther.choices.first(where: { $0.decision == .allow }) else {
            return XCTFail("Missing other mac approval choice")
        }
        loader.answer(otherMacChat, choice: allowOther)
        await eventually("other mac answer in flight") { machine.answersOut == 1 }
        machine.settleAnswer()
        await eventually("other mac settled") {
            if case .answered = loader.entry(for: otherMacChat) { return true }
            return false
        }
        XCTAssertEqual(played.map(\.0), [.error, .error, .soft, .success])
        XCTAssertEqual(played.last?.1, "prompt-answer:\(otherMacChat.storageKey):v1:1")
        XCTAssertNotEqual(played[2].1, played[3].1)

        // Answered elsewhere (409 loser) plays ZERO haptics.
        let loserChat = id("chat-loser")
        loader.appear(loserChat, key: "v1")
        await eventually("loser stream opened") { machine.readCount == 3 }
        machine.send(try approvalEvent("a-loser"), to: loserChat)
        await eventually("loser approval loaded") {
            if case .loaded(.approval) = loader.entry(for: loserChat) { return true }
            return false
        }
        guard case .loaded(.approval(let promptLoser)) = loader.entry(for: loserChat),
              let allowLoser = promptLoser.choices.first(where: { $0.decision == .allow }) else {
            return XCTFail("Missing loser approval choice")
        }
        let countBeforeLoser = played.count
        loader.answer(loserChat, choice: allowLoser)
        await eventually("loser answer in flight") { machine.answersOut == 1 }
        machine.settleAnswer(with: try serverError(409, code: "approval_resolved", details: #","details":{"decision":"deny"}"#))
        await eventually("loser settled") {
            if case .answered = loader.entry(for: loserChat) { return true }
            return false
        }
        XCTAssertEqual(played.count, countBeforeLoser, "Prompt answered elsewhere must play no haptic")

        // Question reply plays .soft on settlement.
        let chatQ = id("chat-question")
        loader.appear(chatQ, key: "vq1")
        await eventually("question stream opened") { machine.readCount == 4 }
        machine.send(try questionEvent(), to: chatQ)
        await eventually("question loaded") {
            if case .loaded(.question) = loader.entry(for: chatQ) { return true }
            return false
        }
        guard case .loaded(.question(let promptQ)) = loader.entry(for: chatQ),
              let option = promptQ.replies.first else {
            return XCTFail("Missing question reply")
        }
        loader.reply(chatQ, with: option)
        await eventually("reply in flight") { machine.answersOut == 1 }
        XCTAssertEqual(played.count, countBeforeLoser)
        machine.settleAnswer()
        await eventually("reply settled") {
            if case .answered = loader.entry(for: chatQ) { return true }
            return false
        }
        XCTAssertEqual(played.map(\.0), [.error, .error, .soft, .success, .soft])
        XCTAssertEqual(played.last?.1, "prompt-answer:\(chatQ.storageKey):vq1:1")
    }
}
