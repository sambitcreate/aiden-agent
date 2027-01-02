import XCTest
@testable import AidenOnTheGo

/// The prompt an Inbox card answers in place (Figma 07), read from a run's
/// frames as the Mac sends them.
final class AidenPendingPromptTests: XCTestCase {
    private let full = AidenPendingPromptAccess(
        canObserve: true, canRespondToApprovals: true, canWriteSchedules: true, canRespondToQuestions: true)
    private let readOnly = AidenPendingPromptAccess(
        canObserve: true, canRespondToApprovals: false, canWriteSchedules: false, canRespondToQuestions: false)

    struct WrongEvent: Error {}

    static func event(runId: String = "run-1", type: String, payload: [String: Any]) throws -> AidenRemoteRunEvent {
        let frame: [String: Any] = [
            "protocolVersion": 1, "streamId": runId, "sequence": 3, "timestamp": "2026-11-27T00:00:00Z",
            "type": type, "terminal": type == "run.ended", "payload": payload,
        ]
        return try AidenRemoteJSONDecoder.decode(
            AidenRemoteRunEvent.self, from: JSONSerialization.data(withJSONObject: frame))
    }

    private func approval(_ payload: [String: Any]) throws -> AidenRemoteRunApproval {
        guard case .approvalRequired(let approval) = try Self.event(type: "approval_required", payload: payload).kind
        else {
            throw WrongEvent()
        }
        return approval
    }

    private func question(_ payload: [String: Any]) throws -> AidenRemoteRunQuestion {
        guard case .questionRequired(let question) = try Self.event(type: "question_required", payload: payload).kind
        else {
            throw WrongEvent()
        }
        return question
    }

    private func plainApproval(scopes: [String], canAllow: Bool = true, toolName: String = "run_command") -> [String:
        Any]
    {
        var payload: [String: Any] = [
            "approvalId": "approval-1", "summary": "Run npm test", "toolCallId": "call-1",
            "toolName": toolName, "canAllow": canAllow,
        ]
        // The Mac sends no scopes for an approval the phone can't allow.
        if canAllow { payload["scopes"] = scopes }
        return payload
    }

    private func questionPayload(options: [String], multiSelect: Bool = false, count: Int = 1) -> [String: Any] {
        let questions: [[String: Any]] = (0..<count).map { index in
            [
                "question": index == 0 ? "Window or aisle?" : "Window or aisle, leg \(index + 1)?",
                "header": "Seat", "multiSelect": multiSelect,
                "options": options.map { ["label": $0, "description": "Pick \($0)"] },
            ]
        }
        return ["promptId": "prompt-1", "toolCallId": "call-1", "questions": questions]
    }

    // MARK: Approvals

    func testTheDemoCardShowsTheCommandAndOffersDenyAlwaysAndAllowOnceInThatOrder() throws {
        let prompt = AidenPendingPrompt.approvalPrompt(
            try approval(AidenDemoInboxPrompts.approvalPayload(approvalId: "approval-1")),
            runId: "run-1",
            access: full
        )
        XCTAssertEqual(prompt.command, AidenDemoInboxPrompts.command)
        XCTAssertEqual(prompt.choices.map(\.label), ["Deny", "Always", "Allow once"])
        XCTAssertEqual(prompt.choices.map(\.decision), [.deny, .allow, .allow])
        XCTAssertEqual(prompt.choices.map(\.scope), [nil, .always, nil])
        XCTAssertEqual(prompt.primaryChoiceID, prompt.choices.last?.id, "Allow once isn't the filled answer")
        XCTAssertEqual(prompt.choices[1].answered, "Always allowed in this workspace")
        XCTAssertNotNil(prompt.choices[1].detail, "Always doesn't say what it remembers")
        XCTAssertEqual(prompt.choices[1].fullLabel, "Allow in this workspace", "VoiceOver lost the Mac's own wording")
        XCTAssertNil(prompt.choices[2].fullLabel, "A label the card didn't shorten repeats itself")
        XCTAssertTrue(prompt.moreChoices.isEmpty)
        XCTAssertNil(prompt.note)
        XCTAssertEqual(prompt.runId, "run-1")
        XCTAssertEqual(prompt.approvalId, "approval-1")
    }

    func testACardsRememberedAllowsGetShortButtonsAndKeepTheMacsWordsInFull() throws {
        var payload = AidenDemoInboxPrompts.approvalPayload(approvalId: "approval-1")
        payload["scopes"] = ["once", "chat", "always"]
        var card = try XCTUnwrap(payload["card"] as? [String: Any])
        // As the Mac's buildApprovalCard words them.
        card["buttons"] = [
            ["label": "Deny", "decision": "deny", "answered": "Denied"],
            ["label": "Allow once", "decision": "allow", "answered": "Allowed once"],
            ["label": "Allow in this chat", "decision": "allow", "scope": "chat", "answered": "Allowed in this chat"],
            [
                "label": "Allow in this workspace", "decision": "allow", "scope": "always",
                "answered": "Always allowed in this workspace",
            ],
        ]
        payload["card"] = card
        let prompt = AidenPendingPrompt.approvalPrompt(try approval(payload), runId: "run-1", access: full)
        XCTAssertEqual(prompt.choices.map(\.label), ["Deny", "Always", "Allow once"])
        XCTAssertEqual(prompt.moreChoices.map(\.label), ["This chat"])
        XCTAssertEqual(prompt.moreChoices.map(\.fullLabel), ["Allow in this chat"])
        XCTAssertEqual(prompt.moreChoices.map(\.answered), ["Allowed in this chat"])
    }

    func testWithoutACardTheBroadestAllowStaysOnTheCardAndTheRestGoBehindMore() throws {
        let prompt = AidenPendingPrompt.approvalPrompt(
            try approval(plainApproval(scopes: ["once", "chat", "always"])),
            runId: "run-1",
            access: full
        )
        XCTAssertEqual(prompt.choices.map(\.scope), [nil, .always, nil])
        XCTAssertEqual(prompt.choices.first?.decision, .deny)
        XCTAssertEqual(prompt.moreChoices.map(\.scope), [.chat])
        XCTAssertNil(prompt.command, "A summary without a command body isn't shown as one")
        XCTAssertEqual(prompt.headline, "Run npm test")
    }

    func testAOneTimeOnlyApprovalOffersDenyAndAllowOnce() throws {
        let prompt = AidenPendingPrompt.approvalPrompt(
            try approval(plainApproval(scopes: ["once"])), runId: "run-1", access: full)
        XCTAssertEqual(prompt.choices.map(\.decision), [.deny, .allow])
        XCTAssertEqual(prompt.choices.map(\.scope), [nil, nil])
    }

    func testAnApprovalThePhoneCantAllowOffersOnlyDenyAndSaysWhy() throws {
        let prompt = AidenPendingPrompt.approvalPrompt(
            try approval(plainApproval(scopes: ["once", "always"], canAllow: false)),
            runId: "run-1",
            access: full
        )
        XCTAssertEqual(prompt.choices.map(\.decision), [.deny])
        XCTAssertNil(prompt.primaryChoiceID)
        XCTAssertNotNil(prompt.note)
    }

    func testAScheduledTaskWithoutTheScheduleGrantCantBeAllowed() throws {
        let access = AidenPendingPromptAccess(
            canObserve: true, canRespondToApprovals: true, canWriteSchedules: false, canRespondToQuestions: true)
        let prompt = AidenPendingPrompt.approvalPrompt(
            try approval(plainApproval(scopes: ["once"], toolName: "schedule_task")),
            runId: "run-1",
            access: access
        )
        XCTAssertEqual(prompt.choices.map(\.decision), [.deny])
        XCTAssertNotNil(prompt.note)
    }

    func testAPhoneThatMayOnlyReadTheRunOffersNoAnswers() throws {
        let prompt = AidenPendingPrompt.approvalPrompt(
            try approval(AidenDemoInboxPrompts.approvalPayload(approvalId: "approval-1")),
            runId: "run-1",
            access: readOnly
        )
        XCTAssertTrue(prompt.choices.isEmpty)
        XCTAssertTrue(prompt.moreChoices.isEmpty)
        XCTAssertEqual(prompt.command, AidenDemoInboxPrompts.command, "The command still shows")
        XCTAssertNotNil(prompt.note)
    }

    func testARunWithBothPromptsOpenShowsItsApprovalFirst() throws {
        let made = AidenPendingPrompt.make(
            runId: "run-1",
            approvals: [try approval(plainApproval(scopes: ["once"]))],
            questions: [try question(questionPayload(options: ["Window", "Aisle"]))],
            access: full
        )
        guard case .approval = made else { return XCTFail("Got \(String(describing: made))") }
        XCTAssertNil(AidenPendingPrompt.make(runId: "run-1", approvals: [], questions: [], access: full))
    }

    // MARK: Questions

    func testOneSingleChoiceQuestionGetsAQuickReplyPerOption() throws {
        let prompt = AidenPendingPrompt.questionPrompt(
            try question(AidenDemoInboxPrompts.questionPayload(promptId: "prompt-1")),
            runId: "run-1",
            access: full
        )
        XCTAssertEqual(prompt.question, AidenDemoInboxPrompts.question)
        XCTAssertEqual(prompt.replies.map(\.text), AidenDemoInboxPrompts.replies)
        XCTAssertTrue(prompt.canRespond)
        XCTAssertEqual(AidenPendingPrompt.question(prompt).headline, AidenDemoInboxPrompts.question)
    }

    func testARecommendedOptionIsMarkedAndAnswersWithItsOwnLabel() throws {
        let prompt = AidenPendingPrompt.questionPrompt(
            try question(questionPayload(options: ["Window (Recommended)", "Aisle"])),
            runId: "run-1",
            access: full
        )
        let first = try XCTUnwrap(prompt.replies.first)
        XCTAssertEqual(first.text, "Window")
        XCTAssertTrue(first.isRecommended)
        XCTAssertEqual(first.answer, "Window (Recommended)")
        XCTAssertFalse(prompt.replies[1].isRecommended)
    }

    func testQuestionsAQuickReplyCantAnswerAreAnsweredInTheChat() throws {
        let cases: [(String, [String: Any])] = [
            ("multi-select", questionPayload(options: ["A", "B"], multiSelect: true)),
            ("two questions", questionPayload(options: ["A", "B"], count: 2)),
            ("five options", questionPayload(options: ["A", "B", "C", "D", "E"])),
        ]
        for (name, payload) in cases {
            let prompt = AidenPendingPrompt.questionPrompt(try question(payload), runId: "run-1", access: full)
            XCTAssertTrue(prompt.replies.isEmpty, name)
            XCTAssertTrue(prompt.canRespond, name)
        }
    }

    func testAPhoneThatMayNotAnswerQuestionsGetsNoReplies() throws {
        let prompt = AidenPendingPrompt.questionPrompt(
            try question(questionPayload(options: ["Window", "Aisle"])),
            runId: "run-1",
            access: readOnly
        )
        XCTAssertTrue(prompt.replies.isEmpty)
        XCTAssertFalse(prompt.canRespond)
    }

    func testAQuickReplySendsItsOptionAsTheOnlyAnswer() throws {
        let reply = AidenPendingQuestionReply(text: "Window", answer: "Window (Recommended)", isRecommended: true)
        let body =
            try JSONSerialization.jsonObject(
                with: JSONEncoder().encode(AidenPendingPrompt.request(for: reply))
            ) as? [String: Any]
        XCTAssertEqual(body?["cancelled"] as? Bool, false)
        let answers = try XCTUnwrap(body?["answers"] as? [[String: Any]])
        XCTAssertEqual(answers.count, 1)
        XCTAssertEqual(answers.first?["questionIndex"] as? Int, 0)
        let sent = try XCTUnwrap(answers.first.flatMap { Self.strings(in: $0) })
        XCTAssertTrue(sent.contains("Window (Recommended)"), "The answer sent was \(sent)")
    }

    private static func strings(in object: Any) -> [String] {
        switch object {
        case let string as String: [string]
        case let array as [Any]: array.flatMap(strings(in:))
        case let dictionary as [String: Any]: dictionary.values.flatMap(strings(in:))
        default: []
        }
    }

    // MARK: Card age and announcements

    func testTheCardCountsItsWaitFromWhenTheRowStartedWaitingAsThePlainRowDoes() {
        let now = Date(timeIntervalSince1970: 1_787_100_000)
        let waiting = AidenChatSummary(
            id: "chat-1", workspaceId: "default", title: "Chat", titlePending: false,
            createdAt: now.addingTimeInterval(-4 * 3600), updatedAt: now.addingTimeInterval(-30),
            revision: "rev-1", activity: .active, rowState: .needsApproval, unread: false,
            inbox: AidenChatInboxSignals(attentionSince: now.addingTimeInterval(-2 * 3600))
        )
        // A newer update to the row doesn't restart how long it has waited.
        XCTAssertEqual(AidenInboxDuration.text(since: AidenInboxPromptCard.waitingSince(waiting), now: now), "2h")

        var replied = waiting
        replied.inbox = AidenChatInboxSignals(lastAssistantAt: now.addingTimeInterval(-5 * 60))
        XCTAssertEqual(AidenInboxDuration.text(since: AidenInboxPromptCard.waitingSince(replied), now: now), "5m")
    }

    func testVoiceOverHearsAnAnswerOnceAndSomeoneElsesAnswerWhenItWins() throws {
        let prompt = try XCTUnwrap(
            AidenPendingPrompt.make(
                runId: "run-1",
                approvals: [approval(plainApproval(scopes: ["once"]))],
                questions: [],
                access: AidenPendingPromptAccess(
                    canObserve: true, canRespondToApprovals: true, canWriteSchedules: true, canRespondToQuestions: true)
            ))
        typealias Entry = AidenPendingPromptLoader.Entry
        XCTAssertEqual(
            AidenInboxPromptCard.announcement(from: .loaded(prompt), to: .answering(prompt, line: "Allowed once")),
            "Allowed once")
        XCTAssertNil(
            AidenInboxPromptCard.announcement(
                from: .answering(prompt, line: "Allowed once"), to: .answered("Allowed once")),
            "The same answer was read out twice"
        )
        XCTAssertEqual(
            AidenInboxPromptCard.announcement(
                from: .answering(prompt, line: "Allowed once"), to: .answered("Denied on the Mac")),
            "Denied on the Mac"
        )
        XCTAssertNil(
            AidenInboxPromptCard.announcement(from: .loading, to: .loaded(prompt)), "A prompt being read is not news")
        XCTAssertNil(
            AidenInboxPromptCard.announcement(from: .answering(prompt, line: "Allowed once"), to: .loaded(prompt)))
    }
}
