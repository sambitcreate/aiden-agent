import Foundation

/// Which computer Home's composer starts a chat on, and whose choice that is:
/// Home's own, or the person's, which Home leaves alone.
struct AidenNewChatAimMachine: Equatable, Sendable {
    enum State: Equatable, Sendable {
        case unaimed
        /// Home keeps the computer on the last one it used, or the default.
        case following(picker: ObjectIdentifier)
        /// The person picked this one.
        case picked(picker: ObjectIdentifier, machine: String)
    }

    /// The picker as Home finds it.
    struct Look: Equatable, Sendable {
        var picker: ObjectIdentifier
        var machine: String?
        /// The computer Home last started a chat on, while it can take another.
        var last: String?
        var canStart: Bool
    }

    enum Event: Equatable, Sendable {
        /// Home appeared, its computers changed, or Send found none chosen.
        case looked(Look)
        case pickedByHand(picker: ObjectIdentifier, machine: String)
    }

    enum Effect: Equatable, Sendable {
        case pick(String)
        /// Back to the default, or what stands in for it.
        case startOver
    }

    private(set) var state: State = .unaimed

    mutating func handle(_ event: Event) -> [Effect] {
        switch (state, event) {
        case (_, .pickedByHand(let picker, let machine)):
            state = .picked(picker: picker, machine: machine)
            return []
        case (.picked(let picker, _), .looked(let look)) where picker == look.picker && look.canStart:
            return []
        case (.unaimed, .looked(let look)), (.following, .looked(let look)), (.picked, .looked(let look)):
            state = .following(picker: look.picker)
            if let last = look.last {
                return last == look.machine ? [] : [.pick(last)]
            }
            return look.canStart ? [] : [.startOver]
        }
    }
}
