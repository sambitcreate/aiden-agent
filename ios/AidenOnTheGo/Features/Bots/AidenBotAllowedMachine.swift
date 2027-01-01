import Foundation

/// The actions a Bot may take without asking: reading the list, and taking one
/// entry out of it. Only whole lists are kept, never part of one.
struct AidenBotAllowedMachine: Equatable, Sendable {
    typealias Token = UInt64
    typealias Entries = [AidenBotAllowedEntry]

    enum Failure: Equatable, Sendable {
        case load
        case remove
    }

    enum State: Equatable, Sendable {
        case cold
        case loading(Token, over: Entries?)
        case loaded(Entries)
        /// The entry stays listed until the Mac agrees.
        case removing(String, Token, from: Entries)
        case failed(Failure, over: Entries?)
    }

    enum Event: Equatable, Sendable {
        /// Takes over from anything that is out, a removal too.
        case asked
        case removeAsked(String)
        /// The whole list, read or as a removal left it.
        case answered(Token, Entries)
        case failed(Token)
        /// Nobody waits for the answer any more: what showed before stands.
        case stopped(Token)
        /// This phone may no longer see the list.
        case cleared
    }

    enum Effect: Equatable, Sendable {
        case load(Token)
        case remove(String, Token)
    }

    private(set) var state: State = .cold
    private var lastToken: Token = 0

    var entries: Entries? {
        switch state {
        case .cold: nil
        case .loading(_, let entries), .failed(_, let entries): entries
        case .loaded(let entries), .removing(_, _, let entries): entries
        }
    }

    var removing: String? {
        if case .removing(let id, _, _) = state { return id }
        return nil
    }

    var isLoading: Bool {
        if case .loading = state { return true }
        return false
    }

    var failure: Failure? {
        if case .failed(let failure, _) = state { return failure }
        return nil
    }

    func isCurrent(_ token: Token) -> Bool {
        switch state {
        case .loading(token, _), .removing(_, token, _): true
        case .cold, .loading, .loaded, .removing, .failed: false
        }
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (event, state) {
        case (.asked, _):
            lastToken += 1
            state = .loading(lastToken, over: entries)
            return [.load(lastToken)]

        case (.removeAsked(let id), .loaded(let entries)), (.removeAsked(let id), .failed(_, .some(let entries))):
            guard entries.contains(where: { $0.id == id }) else { return [] }
            lastToken += 1
            state = .removing(id, lastToken, from: entries)
            return [.remove(id, lastToken)]
        case (.removeAsked, .cold), (.removeAsked, .loading), (.removeAsked, .removing), (.removeAsked, .failed(_, nil)):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []

        case (.answered(let token, let entries), _):
            guard isCurrent(token) else { return [] }
            state = .loaded(entries)
            return []

        case (.failed(let token), .loading(let current, let entries)) where current == token:
            state = .failed(.load, over: entries)
            return []
        case (.failed(let token), .removing(_, let current, let entries)) where current == token:
            state = .failed(.remove, over: entries)
            return []

        case (.stopped(let token), .loading(let current, let entries)) where current == token:
            state = entries.map { .loaded($0) } ?? .cold
            return []
        case (.stopped(let token), .removing(_, let current, let entries)) where current == token:
            state = .loaded(entries)
            return []

        case (.failed, _), (.stopped, _):
            return []

        case (.cleared, _):
            state = .cold
            return []
        }
    }
}
