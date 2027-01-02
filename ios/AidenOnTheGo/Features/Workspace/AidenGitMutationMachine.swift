import Foundation

/// One change to Git on the Mac. Its key goes out with every try, so the Mac
/// makes it once however often it is sent.
struct AidenGitChange: Equatable, Sendable {
    enum Request: Equatable, Sendable {
        case commit(snapshot: String, message: String, stagedOnly: Bool)
        case checkout(snapshot: String, branch: String)
        case createBranch(name: String, startPoint: String)
        case push(snapshot: String, remote: String, branch: String)
        case createWorktree(branch: String, name: String)
    }

    let key: UUID
    let request: Request
}

/// The Git change that is out, or the one whose answer was lost. One at a time.
struct AidenGitMutationMachine: Equatable, Sendable {
    enum State: Equatable, Sendable {
        case idle
        case running(AidenGitChange)
        /// Sent, but nothing says whether the Mac made it. Sending it again with
        /// its own key finds out.
        case unsettled(AidenGitChange)
    }

    enum Ending: Equatable, Sendable {
        case made
        case refused
        case unknown
    }

    enum Event: Equatable, Sendable {
        /// `key` is for a new change; the same request made again keeps its own.
        case make(AidenGitChange.Request, key: UUID)
        case retry
        case ended(key: UUID, Ending)
    }

    enum Effect: Equatable, Sendable {
        case send(AidenGitChange)
    }

    private(set) var state: State = .idle

    var isRunning: Bool {
        if case .running = state { return true }
        return false
    }

    /// A change whose answer was lost, for the person to send again.
    var canRetry: Bool {
        switch state {
        case .idle: false
        case .running, .unsettled: true
        }
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (event, state) {
        case (.make(let request, let key), .idle):
            return send(AidenGitChange(key: key, request: request))

        case (.make(let request, let key), .unsettled(let lost)):
            return send(lost.request == request ? lost : AidenGitChange(key: key, request: request))

        case (.retry, .unsettled(let lost)):
            return send(lost)

        case (.make, .running), (.retry, .running), (.retry, .idle):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []

        case (.ended(let key, let ending), .running(let mutation)) where mutation.key == key:
            switch ending {
            case .made, .refused: state = .idle
            case .unknown: state = .unsettled(mutation)
            }
            return []

        case (.ended, .idle), (.ended, .running), (.ended, .unsettled):
            return []
        }
    }

    private mutating func send(_ mutation: AidenGitChange) -> [Effect] {
        state = .running(mutation)
        return [.send(mutation)]
    }
}
