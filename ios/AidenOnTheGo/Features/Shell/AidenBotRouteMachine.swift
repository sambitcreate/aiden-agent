import Foundation

/// What a Bot's route shows while its computer is asked what it opens. What was
/// found stays through another read.
struct AidenBotRouteMachine: Equatable, Sendable {
    typealias Token = UInt64

    /// Whether the Bot's computer can make its first chat.
    enum Start: Equatable, Sendable {
        case blocked, ready, starting
    }

    enum State: Equatable, Sendable {
        case loading
        /// The Bot's one durable chat, which loads itself.
        case session
        /// A machine from before durable sessions: the Bot's newest chat.
        case chat(AidenChat, allowsMutations: Bool)
        /// A machine from before durable sessions, and the Bot has no chat yet.
        case noChat(name: String, start: Start)
        case unavailable(String)
    }

    enum Event: Equatable, Sendable {
        case asked
        case foundSession(Token)
        case foundChat(Token, AidenChat, allowsMutations: Bool)
        case foundNoChat(Token, name: String, canStart: Bool)
        case foundNothing(Token, String)
        /// The open chat's own view has a newer copy.
        case chatChanged(AidenChat)
        case startAsked
        case started
        case startFailed
    }

    enum Effect: Equatable, Sendable {
        case read(Token)
        case start
    }

    private(set) var state: State = .loading
    private var token: Token = 0

    func isCurrent(_ token: Token) -> Bool { token == self.token }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (event, state) {
        case (.asked, _):
            return [read()]

        case (.foundSession(let token), _):
            if isCurrent(token) { state = .session }
            return []
        case (.foundChat(let token, let chat, let allowsMutations), _):
            if isCurrent(token) { state = .chat(chat, allowsMutations: allowsMutations) }
            return []
        // A first chat on its way isn't offered a second time.
        case (.foundNoChat(let token, let name, _), .noChat(_, .starting)):
            if isCurrent(token) { state = .noChat(name: name, start: .starting) }
            return []
        case (.foundNoChat(let token, let name, let canStart), _):
            if isCurrent(token) { state = .noChat(name: name, start: canStart ? .ready : .blocked) }
            return []
        case (.foundNothing(let token, let message), _):
            if isCurrent(token) { state = .unavailable(message) }
            return []

        case (.chatChanged(let chat), .chat(let current, let allowsMutations)):
            if chat.id == current.id { state = .chat(chat, allowsMutations: allowsMutations) }
            return []
        case (.chatChanged, .loading), (.chatChanged, .session), (.chatChanged, .noChat), (.chatChanged, .unavailable):
            return []

        case (.startAsked, .noChat(let name, .ready)):
            state = .noChat(name: name, start: .starting)
            return [.start]
        case (.startAsked, .noChat(_, .blocked)), (.startAsked, .noChat(_, .starting)), (.startAsked, .loading),
             (.startAsked, .session), (.startAsked, .chat), (.startAsked, .unavailable):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []

        case (.started, .noChat(_, .starting)):
            state = .loading
            return [read()]
        case (.startFailed, .noChat(let name, .starting)):
            state = .noChat(name: name, start: .ready)
            return []
        // A read found something else to show meanwhile.
        case (.started, _), (.startFailed, _):
            return []
        }
    }

    private mutating func read() -> Effect {
        token += 1
        return .read(token)
    }
}
