import Foundation

/// One Bot's Chat activity choice: each pick goes out at once, and one made
/// during a save goes next, the last of them winning.
struct AidenBotChatActivityMachine: Equatable, Sendable {
    typealias Token = UInt64

    /// What the Mac holds, and the revision to change it on.
    struct Held: Equatable, Sendable {
        var choice: AidenBotChatActivity
        var revision: String
    }

    enum State: Equatable, Sendable {
        case idle
        case saving(AidenBotChatActivity, Token, next: AidenBotChatActivity?)
        case failed(AidenBotChatActivityFailure)
    }

    enum Event: Equatable, Sendable {
        case picked(AidenBotChatActivity)
        /// The Mac holds the pick: its answer, or a read after a lost one, said so.
        case accepted(Token, Held)
        /// It doesn't. What it holds instead, when it could be read.
        case refused(Token, AidenBotChatActivityFailure, held: Held?)
        /// The save was called off, or its computer is no longer this one.
        case lapsed(Token)
    }

    enum Effect: Equatable, Sendable {
        case save(AidenBotChatActivity, revision: String, Token)
    }

    private(set) var state: State = .idle
    private(set) var held: Held
    private var lastToken: Token = 0

    init(held: Held) {
        self.held = held
    }

    /// The last pick, saved or not.
    var shown: AidenBotChatActivity {
        if case .saving(let target, _, let next) = state { return next ?? target }
        return held.choice
    }

    var isSaving: Bool {
        if case .saving = state { return true }
        return false
    }

    var failure: AidenBotChatActivityFailure? {
        if case .failed(let failure) = state { return failure }
        return nil
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (event, state) {
        case (.picked(let choice), .saving(let target, let token, _)):
            guard choice != shown else { return [] }
            state = .saving(target, token, next: choice)
            return []
        case (.picked(let choice), .idle), (.picked(let choice), .failed):
            guard choice != held.choice else { return [] }
            return [save(choice)]

        case (.accepted(let token, let latest), .saving(_, let current, let next)) where current == token:
            held = latest
            if let next, next != latest.choice { return [save(next)] }
            state = .idle
            return []
        case (.refused(let token, let failure, let latest), .saving(_, let current, _)) where current == token:
            held = latest ?? held
            state = .failed(failure)
            return []
        case (.lapsed(let token), .saving(_, let current, _)) where current == token:
            state = .idle
            return []

        case (.accepted, _), (.refused, _), (.lapsed, _):
            return []
        }
    }

    private mutating func save(_ choice: AidenBotChatActivity) -> Effect {
        lastToken += 1
        state = .saving(choice, lastToken, next: nil)
        return .save(choice, revision: held.revision, lastToken)
    }
}
