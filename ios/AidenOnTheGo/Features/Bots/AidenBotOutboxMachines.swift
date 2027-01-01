import Foundation

// MARK: - The restore

/// The one read of what an earlier launch left unsent. Nothing is written to
/// disk until it has been merged, or its file would be replaced unread.
struct AidenBotOutboxRestoreMachine: Equatable, Sendable {
    typealias Token = Int

    enum State: Equatable, Sendable {
        case unread
        case reading(Token)
        case done
        /// The owner was gone when the read came back. It never returns, so
        /// this chat writes nothing to disk again.
        case ownerGone
    }

    enum Event: Equatable, Sendable {
        case needed
        /// What was read is in the outbox, still unwritten.
        case merged(Token)
        case ownerGone(Token)
        /// Access ended: nothing on disk is to be waited for.
        case purged
    }

    enum Effect: Equatable, Sendable {
        case read(Token)
        case cancelRead
    }

    private(set) var state: State = .unread
    private var lastToken: Token = 0

    func isReading(_ token: Token) -> Bool { state == .reading(token) }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (event, state) {
        case (.needed, .unread):
            lastToken += 1
            state = .reading(lastToken)
            return [.read(lastToken)]
        case (.needed, .reading), (.needed, .done), (.needed, .ownerGone):
            return []

        case (.merged(let token), .reading(let current)):
            if token == current { state = .done }
            return []
        case (.ownerGone(let token), .reading(let current)):
            if token == current { state = .ownerGone }
            return []
        case (.merged, .unread), (.merged, .done), (.merged, .ownerGone),
             (.ownerGone, .unread), (.ownerGone, .done), (.ownerGone, .ownerGone):
            return []

        case (.purged, .reading):
            state = .done
            return [.cancelRead]
        case (.purged, .unread), (.purged, .done), (.purged, .ownerGone):
            state = .done
            return []
        }
    }
}
