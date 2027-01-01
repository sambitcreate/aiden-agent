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
    /// The tapped button, whose line stands in the card's place.
    private(set) var answeredButton: AidenApprovalCardButton?
    private var keys: [Answer: UUID] = [:]
    private var lastToken: Token = 0

    var isAnswering: Bool { state != .idle }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (event, state) {
        case (.received(let next), _):
            if next != nil { answeredButton = nil }
            return show(next)
        case (.receivedInSnapshot(let next), _):
            return show(next)

        case (.answered(let answer, let button, let newKey), .idle):
            guard let card, card.waitId == answer.waitID else { return refuse(event) }
            lastToken += 1
            let key = keys[answer] ?? newKey
            keys[answer] = key
            self.card = nil
            answeredButton = button
            state = .answering(lastToken, answer, card: card, isNewest: true)
            return [.clearNotice, .send(lastToken, answer, key: key)]

        case (.landed(let token), .answering(let current, let answer, _, let isNewest)):
            guard token == current else { return [] }
            state = .idle
            keys[answer] = nil
            return answer.scope == .always && isNewest ? [.noteAlwaysRequested] : []
        case (.failed(let token, let failure), .answering(let current, let answer, let card, let isNewest)):
            guard token == current else { return [] }
            state = .idle
            if !failure.keepsKey { keys[answer] = nil }
            // Nothing the phone sent landed, so the line goes either way.
            answeredButton = nil
            if failure == .gone { return [] }
            if isNewest { self.card = card }
            return failure == .cancelled ? [] : [.reportNotSent]
        case (.landed, .idle), (.failed, .idle):
            return []

        case (.turnMovedOn, _):
            answeredButton = nil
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

    private func refuse(_ event: Event) -> [Effect] {
        AidenMachineTrace.refused(event, in: state, by: Self.self)
        return []
    }
}
