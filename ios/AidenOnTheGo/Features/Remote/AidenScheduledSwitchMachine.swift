import Foundation

/// One task's on/off switch while it is saved. Flips made meanwhile are folded
/// into one more save, sent only if the last one differs from what the
/// computer then has.
struct AidenScheduledSwitchMachine: Equatable, Sendable {
    struct Save: Equatable, Sendable {
        /// The revision of the task the first flip was made on.
        let base: String
        let sent: Bool
        var wanted: Bool
    }

    enum State: Equatable, Sendable {
        case settled
        case saving(Save)
    }

    enum Event: Equatable, Sendable {
        case flip(Bool, stored: Bool, revision: String)
        /// The computer's answer: the value it now has.
        case answered(Bool)
        /// The task left the list, so there is nothing more to send.
        case gone
        case failed
    }

    enum Effect: Equatable, Sendable {
        case send(Bool)
        /// Tells a run, delete or edit that waited whether it may go ahead.
        case ended(landed: Bool)
        /// The computer kept another value; the list says which.
        case reload
    }

    private(set) var state: State = .settled

    var save: Save? {
        if case .saving(let save) = state { return save }
        return nil
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (state, event) {
        case (.settled, .flip(let wanted, let stored, let revision)):
            guard wanted != stored else { return [] }
            state = .saving(Save(base: revision, sent: wanted, wanted: wanted))
            return [.send(wanted)]
        case (.saving(var save), .flip(let wanted, _, _)):
            save.wanted = wanted
            state = .saving(save)
            return []
        case (.saving(let save), .answered(let enabled)):
            // Taken at its word rather than asked again.
            guard enabled == save.sent else {
                state = .settled
                return [.ended(landed: true), .reload]
            }
            guard enabled != save.wanted else {
                state = .settled
                return [.ended(landed: true)]
            }
            state = .saving(Save(base: save.base, sent: save.wanted, wanted: save.wanted))
            return [.send(save.wanted)]
        case (.saving, .gone):
            state = .settled
            return [.ended(landed: true)]
        case (.saving, .failed):
            state = .settled
            return [.ended(landed: false)]
        case (.settled, .answered), (.settled, .gone), (.settled, .failed):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []
        }
    }
}
