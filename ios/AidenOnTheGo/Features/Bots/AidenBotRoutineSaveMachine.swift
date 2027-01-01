import Foundation

/// Saving or deleting one routine from its editor.
struct AidenBotRoutineSaveMachine: Equatable, Sendable {
    /// A new routine as it was asked for, with the key that stops the computer
    /// making it twice.
    struct Attempt: Equatable, Sendable {
        let request: AidenBotRoutineCreateRequest
        let key: UUID
    }

    enum State: Equatable, Sendable {
        /// `unanswered` may have reached the computer.
        case editing(unanswered: Attempt?)
        case creating(Attempt)
        case updating
        case deleting
        case done
    }

    enum Event: Equatable, Sendable {
        case createAsked(AidenBotRoutineCreateRequest, newKey: UUID)
        case updateAsked(AidenBotRoutineUpdateRequest)
        case deleteAsked
        case landed
        /// The routine changed or went on the computer, which trying again can't fix.
        case outdated(String)
        case failed(String, mayHaveArrived: Bool)
        case stopped
        case messageDismissed
    }

    enum Effect: Equatable, Sendable {
        case create(Attempt)
        case update(AidenBotRoutineUpdateRequest)
        case delete
        case close
        /// Read the list again, saying why when there is something to say.
        case reread(String?)
    }

    private(set) var state: State = .editing(unanswered: nil)
    private(set) var message: String?

    var isBusy: Bool {
        switch state {
        case .creating, .updating, .deleting, .done: true
        case .editing: false
        }
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (event, state) {
        case (.createAsked(let request, let newKey), .editing(let unanswered)):
            // The key belongs to these exact words: changed ones are a new routine.
            let attempt = unanswered.flatMap { $0.request == request ? $0 : nil } ?? Attempt(request: request, key: newKey)
            message = nil
            state = .creating(attempt)
            return [.create(attempt)]
        case (.updateAsked(let request), .editing):
            message = nil
            state = .updating
            return [.update(request)]

        case (.deleteAsked, .editing):
            message = nil
            state = .deleting
            return [.delete]

        case (.landed, .creating), (.landed, .updating), (.landed, .deleting):
            state = .done
            return [.close]
        case (.outdated(let why), .updating), (.outdated(let why), .deleting):
            state = .done
            return [.reread(why), .close]

        case (.failed(let why, let mayHaveArrived), .creating(let attempt)):
            message = why
            state = .editing(unanswered: mayHaveArrived ? attempt : nil)
            return mayHaveArrived ? [.reread(nil)] : []
        case (.failed(let why, _), .updating), (.failed(let why, _), .deleting):
            message = why
            state = .editing(unanswered: nil)
            return []
        case (.stopped, .creating(let attempt)):
            state = .editing(unanswered: attempt)
            return []
        case (.stopped, .updating), (.stopped, .deleting):
            state = .editing(unanswered: nil)
            return []

        case (.messageDismissed, _):
            message = nil
            return []

        case (.createAsked, .creating), (.createAsked, .updating), (.createAsked, .deleting), (.createAsked, .done),
             (.updateAsked, .creating), (.updateAsked, .updating), (.updateAsked, .deleting), (.updateAsked, .done),
             (.deleteAsked, .creating), (.deleteAsked, .updating), (.deleteAsked, .deleting), (.deleteAsked, .done),
             (.landed, .editing), (.landed, .done),
             (.outdated, .editing), (.outdated, .creating), (.outdated, .done),
             (.failed, .editing), (.failed, .done),
             (.stopped, .editing), (.stopped, .done):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []
        }
    }
}
