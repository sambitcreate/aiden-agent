import Foundation

/// Reading the task list against changes made here. A list that went out
/// before a change was answered may not have it, so it isn't used: the list is
/// read once more instead, by the same load.
struct AidenScheduledListMachine: Equatable, Sendable {
    typealias Token = Int

    enum State: Equatable, Sendable {
        case idle
        /// `isStale` is whether a change was answered since this read went out.
        case reading(Token, isStale: Bool)
    }

    enum Event: Equatable, Sendable {
        case load
        /// The computer answered a change to the tasks or their settings.
        case changed
        case answered(Token)
        case ended(Token)
    }

    enum Effect: Equatable, Sendable {
        case read(Token)
        /// A read is out already; its end is this load's end too.
        case join
        /// The answer is the newest there is.
        case adopt
    }

    private(set) var state: State = .idle
    private var lastToken: Token = 0

    var isReading: Bool { state != .idle }

    private mutating func read() -> Effect {
        lastToken += 1
        state = .reading(lastToken, isStale: false)
        return .read(lastToken)
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (state, event) {
        case (.idle, .load): return [read()]
        case (.reading, .load): return [.join]
        case (.idle, .changed): return []
        case (.reading(let token, _), .changed):
            state = .reading(token, isStale: true)
            return []
        case (.reading(let current, let isStale), .answered(let token)):
            guard token == current else { return [] }
            return isStale ? [read()] : [.adopt]
        case (.reading(let current, _), .ended(let token)):
            if token == current { state = .idle }
            return []
        case (.idle, .answered), (.idle, .ended):
            return []
        }
    }
}
