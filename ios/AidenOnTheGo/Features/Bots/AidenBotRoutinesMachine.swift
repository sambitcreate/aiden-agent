import Foundation

/// A Bot's routines as the computer last gave them, with the switches flipped
/// since laid on top.
struct AidenBotRoutinesMachine: Equatable, Sendable {
    typealias Token = UInt64

    struct Reading: Equatable, Sendable {
        let token: Token
        /// A change landed after this went out, so its answer may be older.
        var isOutdated = false
    }

    enum State: Equatable, Sendable {
        /// Nothing to show yet. Nil once its read was called off.
        case cold(Reading?)
        case loaded([AidenBotRoutine], Reading?)
        case failed
    }

    enum Event: Equatable, Sendable {
        case asked
        case savedCopy(Token, [AidenBotRoutine])
        case loaded(Token, [AidenBotRoutine])
        case failed(Token, String)
        case stopped(Token)
        case flipped(id: String, on: Bool)
        case flipSaved(id: String, AidenBotRoutine)
        case flipFailed(id: String, String)
        /// Called off, or the pairing went: the switch goes back quietly.
        case flipStopped(id: String)
        case saved(AidenBotRoutine)
        case deleted(id: String)
        /// The list has to be read again, saying why when there is something to say.
        case outdated(String?)
    }

    enum Effect: Equatable, Sendable {
        case read(Token)
        case send(AidenBotRoutine, on: Bool)
        /// The rows changed: keep them for the next time this opens.
        case keep([AidenBotRoutine])
    }

    private(set) var state: State = .cold(nil)
    /// Each switch the computer hasn't answered yet, by routine.
    private(set) var flips: [String: Bool] = [:]
    private(set) var message: String?
    /// Why the list is being read again: said with the answer rather than
    /// cleared by it.
    private var reason: String?
    private var lastToken: Token = 0

    var routines: [AidenBotRoutine] {
        if case .loaded(let routines, _) = state { return routines }
        return []
    }

    func isOn(_ routine: AidenBotRoutine) -> Bool { flips[routine.id] ?? routine.enabled }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (event, state) {
        case (.asked, _):
            return [read()]

        case (.savedCopy(let token, let routines), .cold(let reading?)) where reading.token == token:
            state = .loaded(routines, reading)
            return []
        // The computer answered first.
        case (.savedCopy, _):
            return []

        case (.loaded(let token, _), .cold(let reading?)) where reading.token == token && reading.isOutdated,
             (.loaded(let token, _), .loaded(_, let reading?)) where reading.token == token && reading.isOutdated:
            return [read()]
        case (.loaded(let token, let routines), .cold(let reading?)) where reading.token == token,
             (.loaded(let token, let routines), .loaded(_, let reading?)) where reading.token == token:
            state = .loaded(routines, nil)
            message = reason
            reason = nil
            return [.keep(routines)]

        case (.failed(let token, let message), .cold(let reading?)) where reading.token == token:
            state = .failed
            self.message = reason ?? message
            reason = nil
            return []
        case (.failed(let token, let message), .loaded(let routines, let reading?)) where reading.token == token:
            state = .loaded(routines, nil)
            self.message = reason ?? message
            reason = nil
            return []
        case (.stopped(let token), .cold(let reading?)) where reading.token == token:
            state = .cold(nil)
            reason = nil
            return []
        case (.stopped(let token), .loaded(let routines, let reading?)) where reading.token == token:
            state = .loaded(routines, nil)
            reason = nil
            return []
        case (.loaded, _), (.failed, _), (.stopped, _):
            return []

        case (.flipped(let id, let on), .loaded(let routines, _)):
            guard flips[id] == nil, let routine = routines.first(where: { $0.id == id }) else {
                AidenMachineTrace.refused(event, in: state, by: Self.self)
                return []
            }
            flips[id] = on
            return [.send(routine, on: on)]
        case (.flipped, .cold), (.flipped, .failed):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []

        case (.flipSaved(let id, let routine), .loaded(var routines, let reading)):
            flips[id] = nil
            guard let index = routines.firstIndex(where: { $0.id == routine.id }) else { return [] }
            routines[index] = routine
            state = .loaded(routines, outdated(reading))
            return [.keep(routines)]
        case (.flipSaved(let id, _), .cold), (.flipSaved(let id, _), .failed),
             (.flipStopped(let id), _):
            flips[id] = nil
            return []
        case (.flipFailed(let id, let message), _):
            flips[id] = nil
            self.message = message
            reason = message
            return [read()]

        case (.saved(let routine), .loaded(var routines, let reading)):
            if let index = routines.firstIndex(where: { $0.id == routine.id }) {
                routines[index] = routine
            } else {
                routines.append(routine)
            }
            state = .loaded(routines, outdated(reading))
            return [.keep(routines)]
        case (.saved, .cold), (.saved, .failed):
            return [read()]

        case (.deleted(let id), .loaded(var routines, let reading)):
            routines.removeAll { $0.id == id }
            flips[id] = nil
            state = .loaded(routines, outdated(reading))
            return [.keep(routines)]
        case (.deleted, .cold), (.deleted, .failed):
            return [read()]

        case (.outdated(let why), _):
            if let why { (message, reason) = (why, why) }
            return [read()]
        }
    }

    private func outdated(_ reading: Reading?) -> Reading? {
        reading.map { Reading(token: $0.token, isOutdated: true) }
    }

    private mutating func read() -> Effect {
        lastToken += 1
        switch state {
        case .cold, .failed: state = .cold(Reading(token: lastToken))
        case .loaded(let routines, _): state = .loaded(routines, Reading(token: lastToken))
        }
        return .read(lastToken)
    }
}
