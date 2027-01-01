import Foundation

/// How an answer to a card the Bot waits on failed to land.
enum AidenBotAnswerFailure: Equatable, Sendable {
    /// Nothing waits on the Mac any more: answered elsewhere, or withdrawn.
    case gone
    case cancelled
    /// The Mac turned it down without running it, so the next try is a new request.
    case refused
    /// It may have reached the Mac, so the same answer goes again under its key.
    case unknown

    init(_ error: Error, goneCodes: Set<String> = []) {
        if error is CancellationError {
            self = .cancelled
        } else if case let AidenRemoteClientError.server(_, body) = error, goneCodes.contains(body.code.rawValue) {
            self = .gone
        } else {
            self = aidenBotSessionFailureIsAmbiguous(error) ? .unknown : .refused
        }
    }

    var keepsKey: Bool {
        switch self {
        case .cancelled, .unknown: true
        case .gone, .refused: false
        }
    }
}

/// The tool approval a Bot waits on, and the person's answer to it. The card
/// goes as the button is tapped and comes back if the answer doesn't land. The
/// Mac can send another card, or the same one, while an answer is on its way,
/// so the card and the answered line are kept beside the answer.
struct AidenBotApprovalMachine: Equatable, Sendable {
    typealias Token = Int

    struct Answer: Hashable, Sendable {
        let waitID: String
        let decision: AidenApprovalDecision
        let scope: AidenApprovalScope?
    }

    /// The tapped button, and the answer it stands for.
    private struct Line: Equatable, Sendable {
        let token: Token
        let button: AidenApprovalCardButton
    }

    enum State: Equatable, Sendable {
        case idle
        /// The card comes back on a failure only while it is still the newest.
        case answering(Token, Answer, card: AidenRemoteBotApproval, isNewest: Bool)
    }

    enum Event: Equatable, Sendable {
        case received(AidenRemoteBotApproval?)
        /// The session as it stands, which can still show the card just answered.
        case receivedInSnapshot(AidenRemoteBotApproval?)
        case answered(Answer, button: AidenApprovalCardButton?, newKey: UUID)
        case landed(Token)
        case failed(Token, AidenBotAnswerFailure)
        /// The turn went on or ended, so the last answer is old news.
        case turnMovedOn
        /// The chat closed, its feed opens again or its access ended: an answer
        /// on its way no longer holds the card.
        case letGo
    }

    enum Effect: Equatable, Sendable {
        case send(Token, Answer, key: UUID)
        case clearNotice
        case noteAlwaysRequested
        case reportNotSent
    }

    private(set) var state: State = .idle
    private(set) var card: AidenRemoteBotApproval?
    private var line: Line?
    private var keys: [Answer: UUID] = [:]
    private var lastToken: Token = 0

    var isAnswering: Bool { state != .idle }
    /// Its line stands in the card's place.
    var answeredButton: AidenApprovalCardButton? { line?.button }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (event, state) {
        case (.received(let next), _):
            if next != nil { line = nil }
            return show(next)
        case (.receivedInSnapshot(let next), _):
            return show(next)

        case (.answered(let answer, let button, let newKey), .idle):
            guard let card, card.waitId == answer.waitID else { return refuse(event) }
            lastToken += 1
            let key = keys[answer] ?? newKey
            keys[answer] = key
            self.card = nil
            line = button.map { Line(token: lastToken, button: $0) }
            state = .answering(lastToken, answer, card: card, isNewest: true)
            return [.clearNotice, .send(lastToken, answer, key: key)]

        case (.landed(let token), .answering(let current, let answer, _, let isNewest)):
            guard token == current else { return [] }
            state = .idle
            keys[answer] = nil
            return answer.scope == .always && isNewest ? [.noteAlwaysRequested] : []
        case (.failed(let token, let failure), .answering(let current, let answer, let card, let isNewest)):
            guard token == current else {
                endLine(of: token)
                return []
            }
            state = .idle
            if !failure.keepsKey { keys[answer] = nil }
            // Nothing the phone sent landed, so the line goes either way.
            line = nil
            if failure == .gone { return [] }
            if isNewest { self.card = card }
            return failure == .cancelled ? [] : [.reportNotSent]
        case (.failed(let token, _), .idle):
            endLine(of: token)
            return []
        case (.landed, .idle):
            return []

        case (.turnMovedOn, _):
            line = nil
            return []
        case (.letGo, _):
            state = .idle
            return [.clearNotice]

        case (.answered, .answering):
            return refuse(event)
        }
    }

    private mutating func show(_ next: AidenRemoteBotApproval?) -> [Effect] {
        keys = keys.filter { $0.key.waitID == next?.waitId }
        card = next
        if case .answering(let token, let answer, let card, _) = state {
            state = .answering(token, answer, card: card, isNewest: false)
        }
        return [.clearNotice]
    }

    /// An answer let go of can still fail. Its line goes then, and a later answer's stays.
    private mutating func endLine(of token: Token) {
        if line?.token == token { line = nil }
    }

    private func refuse(_ event: Event) -> [Effect] {
        AidenMachineTrace.refused(event, in: state, by: Self.self)
        return []
    }
}

// MARK: - Cards answered once

protocol AidenBotWaitingCard: Equatable, Sendable {
    var waitId: String { get }
}

extension AidenRemoteBotQuestion: AidenBotWaitingCard {}
extension AidenRemoteBotHandoff: AidenBotWaitingCard {}
extension AidenRemoteBotAccessRequest: AidenBotWaitingCard {}

/// A question, a hand-off or an access request the Bot waits on, and the
/// person's answer to it. The card goes as the answer is given and comes back
/// if that doesn't land, unless the Mac has sent a card, or none, since.
struct AidenBotWaitingCardMachine<Card: AidenBotWaitingCard, Answer: Equatable & Sendable>: Equatable, Sendable {
    typealias Token = Int

    enum State: Equatable, Sendable {
        case idle
        case answering(Token, Card, Answer, isNewest: Bool)
    }

    enum Event: Equatable, Sendable {
        case received(Card?)
        case answered(Answer, newKey: UUID)
        case landed(Token)
        case failed(Token, AidenBotAnswerFailure)
        /// Something other than an answer found this wait over on the Mac.
        case ended(waitID: String)
    }

    enum Effect: Equatable, Sendable {
        case send(Token, waitID: String, Answer, key: UUID)
    }

    private struct KeptKey: Equatable, Sendable {
        let answer: Answer
        let key: UUID
    }

    /// Each answer to an access request keeps its key until one lands, and the
    /// Mac's word that the wait is over ends the card even when it was sent
    /// again meanwhile. A question or hand-off keeps the last answer's key.
    private let isAccessRequest: Bool
    private(set) var state: State = .idle
    private(set) var card: Card?
    private var keptWaitID: String?
    private var keys: [KeptKey] = []
    private var lastToken: Token = 0

    init(isAccessRequest: Bool = false) {
        self.isAccessRequest = isAccessRequest
    }

    var isAnswering: Bool { state != .idle }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (event, state) {
        case (.received(let next), _):
            card = next
            if case .answering(let token, let card, let answer, _) = state {
                state = .answering(token, card, answer, isNewest: false)
            }
            return []

        case (.answered(let answer, let newKey), .idle):
            guard let card else { return refuse(event) }
            lastToken += 1
            let key = takeKey(for: answer, waitID: card.waitId, newKey: newKey)
            self.card = nil
            state = .answering(lastToken, card, answer, isNewest: true)
            return [.send(lastToken, waitID: card.waitId, answer, key: key)]

        case (.landed(let token), .answering(let current, let answered, _, _)):
            guard token == current else { return [] }
            state = .idle
            keys = []
            if isAccessRequest { end(answered.waitId) }
            return []
        case (.failed(let token, let failure), .answering(let current, let answered, let answer, let isNewest)):
            guard token == current else { return [] }
            state = .idle
            if !failure.keepsKey { keys.removeAll { $0.answer == answer } }
            if failure == .gone {
                if isAccessRequest { end(answered.waitId) }
            } else if isNewest {
                card = answered
            }
            return []
        case (.landed, .idle), (.failed, .idle):
            return []

        case (.ended(let waitID), _):
            end(waitID)
            return []

        case (.answered, .answering):
            return refuse(event)
        }
    }

    private mutating func end(_ waitID: String) {
        if card?.waitId == waitID { card = nil }
    }

    private mutating func takeKey(for answer: Answer, waitID: String, newKey: UUID) -> UUID {
        if keptWaitID != waitID { keys = [] }
        keptWaitID = waitID
        if !isAccessRequest { keys.removeAll { $0.answer != answer } }
        if let kept = keys.first(where: { $0.answer == answer }) { return kept.key }
        keys.append(KeptKey(answer: answer, key: newKey))
        return newKey
    }

    private func refuse(_ event: Event) -> [Effect] {
        AidenMachineTrace.refused(event, in: state, by: Self.self)
        return []
    }
}

// MARK: - The plan

/// The plan a Bot shows, and what the person answered. The Mac alone changes a
/// plan, so an answer shows nothing but its own progress. Each plan has its own
/// answer: one can still be on its way when the next plan arrives.
struct AidenBotPlanMachine: Equatable, Sendable {
    typealias Token = Int

    struct Answer: Equatable, Sendable {
        let token: Token
        let decision: AidenBotPlanDecision
        /// No other plan, or the same one changed, has shown since.
        var isNewest: Bool
    }

    /// Where the plan that shows stands.
    enum State: Equatable, Sendable {
        case none
        case waiting
        case answering
    }

    enum Event: Equatable, Sendable {
        case received(AidenRemoteBotPlan?)
        case answered(AidenBotPlanDecision, newKey: UUID)
        case landed(Token)
        case failed(Token, AidenBotAnswerFailure)
        /// The chat closed, its feed opens again, its access ended or plans came
        /// or went: no answer on its way counts any more.
        case letGo
    }

    enum Effect: Equatable, Sendable {
        case send(Token, planID: String, AidenBotPlanDecision, key: UUID)
    }

    private struct KeyedAnswer: Hashable, Sendable {
        let planID: String
        let decision: AidenBotPlanDecision
    }

    private(set) var plan: AidenRemoteBotPlan?
    private(set) var answers: [String: Answer] = [:]
    /// The last answer to the plan that shows didn't land.
    private(set) var didFail = false
    private var keys: [KeyedAnswer: UUID] = [:]
    private var lastToken: Token = 0

    var state: State {
        guard let plan else { return .none }
        return answers[plan.planId] == nil ? .waiting : .answering
    }

    func isCurrent(_ token: Token) -> Bool { answers.values.contains { $0.token == token } }

    mutating func handle(_ event: Event) -> [Effect] {
        switch event {
        case .received(let next):
            show(next)
            return []

        case .answered(let decision, let newKey):
            guard let plan, answers[plan.planId] == nil, plan.allows(decision) else {
                AidenMachineTrace.refused(event, in: state, by: Self.self)
                return []
            }
            lastToken += 1
            let keyed = KeyedAnswer(planID: plan.planId, decision: decision)
            let key = keys[keyed] ?? newKey
            keys[keyed] = key
            answers[plan.planId] = Answer(token: lastToken, decision: decision, isNewest: true)
            didFail = false
            return [.send(lastToken, planID: plan.planId, decision, key: key)]

        case .landed(let token):
            if let (planID, answer) = take(token), answer.isNewest {
                keys[KeyedAnswer(planID: planID, decision: answer.decision)] = nil
            }
            return []
        case .failed(let token, let failure):
            guard let (planID, answer) = take(token), answer.isNewest else { return [] }
            if failure == .gone {
                show(nil)
                return []
            }
            if !failure.keepsKey { keys[KeyedAnswer(planID: planID, decision: answer.decision)] = nil }
            didFail = true
            return []

        case .letGo:
            answers = [:]
            didFail = false
            return []
        }
    }

    /// The same plan again, as every new connection sends it, changes nothing.
    private mutating func show(_ next: AidenRemoteBotPlan?) {
        guard next != plan else { return }
        if next?.planId != plan?.planId || next?.status != plan?.status {
            keys = [:]
            didFail = false
        }
        plan = next
        for planID in answers.keys { answers[planID]?.isNewest = false }
    }

    private mutating func take(_ token: Token) -> (planID: String, answer: Answer)? {
        guard let (planID, answer) = answers.first(where: { $0.value.token == token }) else { return nil }
        answers[planID] = nil
        return (planID, answer)
    }
}

// MARK: - Stop and Resume

/// A Stop or Resume the person pressed, until the Mac's own word stands for it.
/// Either can be on its way while the other is: Stop shows first, and a Stop
/// that fails leaves the Resume behind it.
struct AidenBotTurnControlMachine: Equatable, Sendable {
    typealias Token = Int

    enum Control: Equatable, Sendable {
        case none
        case pressed(Token)
        /// The Mac took it, and hasn't said yet what the run does about it.
        case taken
    }

    struct State: Equatable, Sendable {
        var stop: Control = .none
        var resume: Control = .none
    }

    enum Event: Equatable, Sendable {
        /// With when the run it stops started, if the Mac has said.
        case stopPressed(runStartedAt: Int?)
        case stopTaken(Token)
        case stopFailed(Token)
        case resumePressed
        case resumeTaken(Token)
        case resumeFailed(Token)
        /// A Resume that showed nothing until the Mac answered it.
        case resumeAnswered(isRunning: Bool)
        /// What the run is doing, by when it started, or that it does nothing.
        case runReported(startedAt: Int?)
        case turnReported(isRunning: Bool, wasRunning: Bool)
    }

    enum Effect: Equatable, Sendable {
        case sendStop(Token)
        case sendResume(Token)
    }

    private struct Stop: Equatable, Sendable {
        let token: Token
        let runStartedAt: Int?
    }

    private(set) var state = State()
    /// Outlasts the turn's end, until the next turn starts.
    private(set) var stoppedThisTurn = false
    /// A Stop still on its way can outlast the turn it was for.
    private var lastStop: Stop?
    private var lastToken: Token = 0

    mutating func handle(_ event: Event) -> [Effect] {
        switch event {
        case .stopPressed(let runStartedAt):
            if case .pressed = state.stop { return refuse(event) }
            lastToken += 1
            state.stop = .pressed(lastToken)
            lastStop = Stop(token: lastToken, runStartedAt: runStartedAt)
            stoppedThisTurn = true
            return [.sendStop(lastToken)]
        case .stopTaken(let token):
            if state.stop == .pressed(token) { state.stop = .taken }
            return []
        case .stopFailed(let token):
            guard lastStop?.token == token else { return [] }
            state.stop = .none
            stoppedThisTurn = false
            return []

        case .resumePressed:
            if case .pressed = state.resume { return refuse(event) }
            lastToken += 1
            state.resume = .pressed(lastToken)
            return [.sendResume(lastToken)]
        case .resumeTaken(let token):
            if state.resume == .pressed(token) { state.resume = .taken }
            return []
        case .resumeFailed(let token):
            if state.resume == .pressed(token) { state.resume = .none }
            return []
        case .resumeAnswered(let isRunning):
            state.resume = isRunning ? .taken : .none
            return []

        case .runReported(let startedAt):
            // A new run has nothing to stop, and neither does the first one
            // the Mac names after a Stop pressed before any.
            let isAnotherRun = startedAt != nil && startedAt != lastStop?.runStartedAt
            if isAnotherRun || state.stop == .taken { state.stop = .none }
            if isAnotherRun, lastStop?.runStartedAt != nil { stoppedThisTurn = false }
            if startedAt != nil { state.resume = .none }
            return []
        case .turnReported(let isRunning, let wasRunning):
            if isRunning, !wasRunning { stoppedThisTurn = false }
            if !isRunning { state = State() }
            return []
        }
    }

    private func refuse(_ event: Event) -> [Effect] {
        AidenMachineTrace.refused(event, in: state, by: Self.self)
        return []
    }
}

// MARK: - "Needs you" cards

/// The Bot's "Needs you" cards, and the one action on its way for them. An
/// action that settles its card takes it off the list at once. The Mac sends
/// the new list; its receipt alone never changes one.
struct AidenBotIssueMachine: Equatable, Sendable {
    typealias Token = Int

    enum State: Equatable, Sendable {
        case idle
        /// The card goes back to `index` on a failure only while no newer list
        /// has come. Without one it never left.
        case acting(Token, AidenRemoteBotIssue, AidenBotIssueAction, index: Int?, isNewest: Bool)
    }

    enum Event: Equatable, Sendable {
        case received([AidenRemoteBotIssue])
        case acted(AidenRemoteBotIssue, AidenBotIssueAction, newKey: UUID)
        case landed(Token)
        case failed(Token, AidenBotAnswerFailure)
    }

    enum Effect: Equatable, Sendable {
        case send(Token, issueID: String, AidenBotIssueAction, key: UUID)
    }

    private struct KeyedAction: Hashable, Sendable {
        let issueID: String
        let kind: AidenBotIssueActionKind
        let routineID: String?

        init(_ issue: AidenRemoteBotIssue, _ action: AidenBotIssueAction) {
            issueID = issue.id
            kind = action.kind
            routineID = action.routineId
        }
    }

    private(set) var state: State = .idle
    private(set) var issues: [AidenRemoteBotIssue] = []
    private var keys: [KeyedAction: UUID] = [:]
    private var lastToken: Token = 0

    var actingIssue: AidenRemoteBotIssue? {
        if case .acting(_, let issue, _, _, _) = state { return issue }
        return nil
    }

    /// Whether the card is still open and offers this.
    func offers(_ action: AidenBotIssueAction, on issue: AidenRemoteBotIssue) -> Bool {
        !issue.resolved && issue.actions.contains(action) && issues.contains { $0.id == issue.id && !$0.resolved }
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (event, state) {
        case (.received(let next), _):
            issues = next
            if case .acting(let token, let issue, let action, let index, _) = state {
                state = .acting(token, issue, action, index: index, isNewest: false)
            }
            return []

        case (.acted(let issue, let action, let newKey), .idle):
            guard offers(action, on: issue) else { return refuse(event) }
            lastToken += 1
            let keyed = KeyedAction(issue, action)
            let key = keys[keyed] ?? newKey
            keys[keyed] = key
            // Opening a chat fixes nothing, so that card stays.
            let index = action.kind == .openChat ? nil : issues.firstIndex { $0.id == issue.id }
            if let index { issues.remove(at: index) }
            state = .acting(lastToken, issue, action, index: index, isNewest: true)
            return [.send(lastToken, issueID: issue.id, action, key: key)]

        case (.landed(let token), .acting(let current, let issue, let action, _, _)):
            guard token == current else { return [] }
            state = .idle
            keys[KeyedAction(issue, action)] = nil
            return []
        case (.failed(let token, let failure), .acting(let current, let issue, let action, let index, let isNewest)):
            guard token == current else { return [] }
            state = .idle
            if !failure.keepsKey { keys[KeyedAction(issue, action)] = nil }
            if let index, isNewest { issues.insert(issue, at: index) }
            return []
        case (.landed, .idle), (.failed, .idle):
            return []

        case (.acted, .acting):
            return refuse(event)
        }
    }

    private func refuse(_ event: Event) -> [Effect] {
        AidenMachineTrace.refused(event, in: state, by: Self.self)
        return []
    }
}
