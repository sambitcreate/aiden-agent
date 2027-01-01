import Foundation

/// Asking whether a push is allowed and where it goes, before the person
/// confirms it. An answer is good for one confirmation.
struct AidenGitPushMachine: Equatable, Sendable {
    typealias AskID = Int

    enum State: Equatable, Sendable {
        case idle
        case asking(AskID)
        case ready(AidenGitPushCapability, snapshotId: String?)
    }

    enum Event: Equatable, Sendable {
        case prepare
        case answered(AskID, AidenGitPushCapability, snapshotId: String?)
        case failed(AskID)
        case confirm
        case dismiss
    }

    enum Effect: Equatable, Sendable {
        case ask(AskID)
        case sayWhyNot(String?)
        case push(snapshot: String, remote: String, branch: String)
    }

    private(set) var state: State = .idle
    private var lastAsk: AskID = 0

    /// The push to confirm, with its destination.
    var ready: AidenGitPushCapability? {
        if case .ready(let capability, _) = state { return capability }
        return nil
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (event, state) {
        case (.prepare, .idle), (.prepare, .asking), (.prepare, .ready):
            lastAsk += 1
            state = .asking(lastAsk)
            return [.ask(lastAsk)]

        case (.answered(let id, let capability, let snapshotId), .asking(let asked)) where id == asked:
            guard capability.allowed else {
                state = .idle
                return [.sayWhyNot(capability.reason)]
            }
            state = .ready(capability, snapshotId: snapshotId)
            return []

        case (.failed(let id), .asking(let asked)) where id == asked:
            state = .idle
            return []

        case (.confirm, .ready(let capability, let snapshotId)):
            state = .idle
            guard let remote = capability.remote, let branch = capability.branch else { return [] }
            return [.push(snapshot: snapshotId ?? "", remote: remote, branch: branch)]

        case (.dismiss, .ready):
            state = .idle
            return []

        case (.dismiss, .idle), (.dismiss, .asking):
            return []

        case (.confirm, .idle), (.confirm, .asking):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []

        case (.answered, .idle), (.answered, .asking), (.answered, .ready),
             (.failed, .idle), (.failed, .asking), (.failed, .ready):
            return []
        }
    }
}
