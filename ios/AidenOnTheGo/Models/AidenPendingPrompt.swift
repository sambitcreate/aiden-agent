import Foundation

// The prompt a run waits on, as an Inbox card answers it in place
// (docs/plans/ios-new-direction/t1a-shell.md §2). The phone reads it from the
// chat's current run; nothing here touches the network.

/// What this phone may do with a run's prompts on one machine, read from its
/// negotiated grants the way the chat screen reads them for a run it didn't
/// start (`AidenChatViewModel+ForeignRuns`).
struct AidenPendingPromptAccess: Equatable, Sendable {
    /// `runs:observe` and `chat:read`: the card may read the run at all.
    var canObserve: Bool
    /// `approval:respond` and `runs:control`.
    var canRespondToApprovals: Bool
    /// `schedule:write`, needed to allow a scheduled task.
    var canWriteSchedules: Bool
    /// `questions:respond` and `runs:control`.
    var canRespondToQuestions: Bool

    static let none = Self(
        canObserve: false, canRespondToApprovals: false, canWriteSchedules: false, canRespondToQuestions: false)

    init(canObserve: Bool, canRespondToApprovals: Bool, canWriteSchedules: Bool, canRespondToQuestions: Bool) {
        self.canObserve = canObserve
        self.canRespondToApprovals = canRespondToApprovals
        self.canWriteSchedules = canWriteSchedules
        self.canRespondToQuestions = canRespondToQuestions
    }

    /// From a machine's negotiated grants. A Mac without phone run control
    /// offers nothing to read.
    init(installation: AidenInstallation, server: AidenServer?) {
        let observe =
            server?.canObserveForeignRuns == true
            && installation.hasNegotiatedAccess(to: .runsObserve)
            && installation.deviceCapabilities.contains(.chatRead)
        let control =
            observe
            && server?.canControlForeignRuns == true
            && installation.hasNegotiatedAccess(to: .runsControl)
        self.init(
            canObserve: observe,
            canRespondToApprovals: control && installation.hasNegotiatedAccess(to: .approvalRespond),
            canWriteSchedules: installation.hasNegotiatedAccess(to: .scheduleWrite),
            canRespondToQuestions: control && installation.hasNegotiatedAccess(to: .questionsRespond)
        )
    }
}

/// One answer an approval card offers.
struct AidenPendingPromptChoice: Identifiable, Equatable, Sendable {
    /// What the card's button says: short enough for three buttons on one
    /// line ("Always", "This chat").
    let label: String
    let decision: AidenApprovalDecision
    /// The scope sent with an allow; nil for Deny and for a one-time allow,
    /// which the host reads as once.
    let scope: AidenApprovalScope?
    /// The line the card collapses to once this is sent.
    let answered: String
    /// What a remembered scope covers, for VoiceOver and the More menu.
    let detail: String?
    /// The host's own wording when the button shortens it ("Allow in this
    /// workspace"), which VoiceOver and the More menu say in full.
    var fullLabel: String? = nil

    var id: String { "\(decision.rawValue):\(scope?.rawValue ?? "once")" }
}

struct AidenPendingApprovalPrompt: Equatable, Sendable {
    let runId: String
    let approvalId: String
    /// What the run asks, in plain words.
    let headline: String
    /// The exact command, shown as is when the host sends one.
    let command: String?
    /// The answers on the card, in order: Deny, then the broader allow, then
    /// the one-time allow, which leads.
    let choices: [AidenPendingPromptChoice]
    /// Any other allows the host offered, behind More.
    let moreChoices: [AidenPendingPromptChoice]
    /// Why the card can't allow here, when it can't.
    let note: String?

    /// The choice the card fills solid.
    var primaryChoiceID: String? {
        choices.last(where: { $0.decision == .allow })?.id
    }
}

struct AidenPendingQuestionReply: Identifiable, Equatable, Sendable {
    /// What the chip says, without a "(Recommended)" suffix.
    let text: String
    /// The option's label as the host sent it, which is the answer.
    let answer: String
    let isRecommended: Bool

    var id: String { answer }
}

struct AidenPendingQuestionPrompt: Equatable, Sendable {
    let runId: String
    let promptId: String
    let question: String
    /// Quick replies, only for one single-choice question. Anything else is
    /// answered in the chat, and the card offers Reply there instead.
    let replies: [AidenPendingQuestionReply]
    /// False when this phone may read the question but not answer it.
    let canRespond: Bool
}

enum AidenPendingPrompt: Equatable, Sendable {
    case approval(AidenPendingApprovalPrompt)
    case question(AidenPendingQuestionPrompt)

    static let maxQuickReplies = 4

    /// What the card asks, in plain words.
    var headline: String {
        switch self {
        case .approval(let prompt): prompt.headline
        case .question(let prompt): prompt.question
        }
    }

    /// The prompt a run's frames carry: its first approval, else its first
    /// question. A snapshot carries every prompt still open.
    static func make(
        runId: String,
        approvals: [AidenRemoteRunApproval],
        questions: [AidenRemoteRunQuestion],
        access: AidenPendingPromptAccess
    ) -> Self? {
        if let approval = approvals.first {
            return .approval(approvalPrompt(approval, runId: runId, access: access))
        }
        if let question = questions.first {
            return .question(questionPrompt(question, runId: runId, access: access))
        }
        return nil
    }

    static func approvalPrompt(
        _ approval: AidenRemoteRunApproval,
        runId: String,
        access: AidenPendingPromptAccess
    ) -> AidenPendingApprovalPrompt {
        let kind = AidenApprovalKind(toolName: approval.toolName)
        let card = approval.card
        let canRespond = access.canRespondToApprovals
        let hasWrite = kind != .scheduledTask || access.canWriteSchedules
        let hostCanAllow = approval.canAllow && card?.allowOnMac == nil
        let canAllow = canRespond && hostCanAllow && hasWrite
        let sendable = kind == .action ? AidenApprovalScope.offered(approval.scopes?.map(\.rawValue)) : [.once]

        let deny: AidenPendingPromptChoice
        var allows: [AidenPendingPromptChoice] = []
        if let card {
            let button = card.denyButton
            deny = AidenPendingPromptChoice(
                label: button.label, decision: .deny, scope: nil, answered: button.answered, detail: nil)
            if canAllow {
                allows = card.allowButtons(sendable: Set(sendable)).map { button in
                    let scope = button.offeredScope
                    // The host words a remembered allow in full ("Allow in
                    // this workspace"); the button keeps it short, as without
                    // a card, and says the host's words to VoiceOver.
                    let label = scope == .once ? button.label : shortTitle(scope, kind: kind)
                    return AidenPendingPromptChoice(
                        label: label,
                        decision: .allow,
                        scope: scope == .once ? nil : scope,
                        answered: button.answered,
                        detail: AidenApprovalPresentation.scopeDetail(scope, toolName: approval.toolName),
                        fullLabel: label == button.label ? nil : button.label
                    )
                }
            }
        } else {
            deny = AidenPendingPromptChoice(
                label: AidenApprovalPresentation.denyTitle(for: kind),
                decision: .deny,
                scope: nil,
                answered: String(localized: "Denied"),
                detail: nil
            )
            if canAllow {
                allows = sendable.map { scope in
                    AidenPendingPromptChoice(
                        label: shortTitle(scope, kind: kind),
                        decision: .allow,
                        scope: scope == .once ? nil : scope,
                        answered: answeredLine(scope),
                        detail: AidenApprovalPresentation.scopeDetail(scope, toolName: approval.toolName)
                    )
                }
            }
        }

        // The card holds Deny and two allows: the one-time allow, which
        // leads, and the broadest other one ("Always"). The rest go behind More.
        let once = allows.first { $0.scope == nil } ?? allows.last
        let broader = allows.filter { $0 != once }
            .sorted { rank($0.scope) > rank($1.scope) }
        var inline = [deny]
        if let first = broader.first { inline.append(first) }
        if let once { inline.append(once) }
        let more = Array(broader.dropFirst())

        let limit = AidenApprovalPresentation.limit(
            kind: kind,
            canRespond: canRespond,
            hasRequiredWriteCapability: hasWrite,
            canAllow: approval.canAllow && card?.allowOnMac == nil
        )
        let note = card?.allowOnMac ?? limit?.text

        let command = card?.body.flatMap { $0.format == .command ? $0.text : nil }
        let headline =
            [card?.explanation, card?.title, approval.summary]
            .compactMap { $0?.trimmingCharacters(in: .whitespacesAndNewlines) }
            .first { !$0.isEmpty } ?? AidenApprovalPresentation.title(for: kind)

        return AidenPendingApprovalPrompt(
            runId: runId,
            approvalId: approval.approvalId,
            headline: headline,
            command: command,
            choices: canRespond ? inline : [],
            moreChoices: canRespond ? more : [],
            note: note
        )
    }

    static func questionPrompt(
        _ prompt: AidenRemoteRunQuestion,
        runId: String,
        access: AidenPendingPromptAccess
    ) -> AidenPendingQuestionPrompt {
        let first = prompt.questions.first
        var replies: [AidenPendingQuestionReply] = []
        if prompt.questions.count == 1, let first, !first.multiSelect,
            (1...maxQuickReplies).contains(first.options.count)
        {
            replies = first.options.map { option in
                let shown = AidenQuestionAnswerDraft.recommendedLabel(option.label)
                return AidenPendingQuestionReply(
                    text: shown.text, answer: option.label, isRecommended: shown.recommended)
            }
        }
        return AidenPendingQuestionPrompt(
            runId: runId,
            promptId: prompt.promptId,
            question: first?.question ?? String(localized: "Aiden has a question"),
            replies: access.canRespondToQuestions ? replies : [],
            canRespond: access.canRespondToQuestions
        )
    }

    /// The answer a quick reply sends.
    static func request(for reply: AidenPendingQuestionReply) -> AidenQuestionRespondRequest {
        AidenQuestionRespondRequest(cancelled: false, answers: [.option(questionIndex: 0, answer: reply.answer)])
    }

    private static func rank(_ scope: AidenApprovalScope?) -> Int {
        switch scope {
        case .always: 2
        case .chat: 1
        case .once, nil: 0
        }
    }

    private static func shortTitle(_ scope: AidenApprovalScope, kind: AidenApprovalKind) -> String {
        switch scope {
        case .once: AidenApprovalPresentation.allowTitle(for: kind)
        case .chat: String(localized: "This chat")
        case .always: String(localized: "Always")
        }
    }

    private static func answeredLine(_ scope: AidenApprovalScope) -> String {
        switch scope {
        case .once: String(localized: "Allowed once")
        case .chat: String(localized: "Allowed in this chat")
        case .always: String(localized: "Always allowed in this workspace")
        }
    }
}
