import Foundation

/// Pure lifecycle machine for `AidenBotSessionScreenParts` (`bots-chat-start-and-feed`).
/// Tracks which start key owns the live feed, fences feed completion by token,
/// and tracks negotiated feed grants so a feed opened without new grants reopens cleanly.
struct AidenBotSessionFeedLifecycleMachine: Equatable, Sendable {
    typealias Token = UInt64

    enum State: Equatable, Sendable {
        case idle
        case starting(key: String)
        case failed(key: String)
        case running(key: String, token: Token, grants: Set<AidenRemoteCapability>)
        case ended(key: String)
    }

    enum Event: Equatable, Sendable {
        case beginStart(key: String)
        case startFailed(key: String)
        case startFeed(key: String, grants: Set<AidenRemoteCapability>)
        case grantsChanged(Set<AidenRemoteCapability>)
        case feedEnded(token: Token)
        case stop
    }

    enum Effect: Equatable, Sendable {
        case cancelFeed
        case openFeed(token: Token)
        case reopenFeed(Set<AidenRemoteCapability>)
        case clearModel
    }

    private(set) var state: State = .idle
    private var lastToken: Token = 0

    var runningKey: String? {
        if case .running(let key, _, _) = state { return key }
        return nil
    }

    var grants: Set<AidenRemoteCapability> {
        if case .running(_, _, let grants) = state { return grants }
        return []
    }

    var isFailed: Bool {
        if case .failed = state { return true }
        return false
    }

    func isRunning(for key: String) -> Bool {
        if case .running(let runningKey, _, _) = state { return runningKey == key }
        return false
    }

    private mutating func nextToken() -> Token {
        lastToken += 1
        return lastToken
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (state, event) {
        case (.running(let currentKey, _, _), .beginStart(let key)) where currentKey == key:
            // A rebuilt view adopts the already-running feed for the same key.
            return []

        case (.idle, .beginStart(let key)),
             (.starting, .beginStart(let key)),
             (.failed, .beginStart(let key)),
             (.ended, .beginStart(let key)):
            state = .starting(key: key)
            return []

        case (.running, .beginStart(let key)):
            state = .starting(key: key)
            return [.cancelFeed, .clearModel]

        case (.starting(let current), .startFailed(let key)):
            guard current == key else { return [] }
            state = .failed(key: key)
            return []

        case (.idle, .startFailed), (.failed, .startFailed), (.running, .startFailed), (.ended, .startFailed):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []

        case (.idle, .startFeed(let key, let grants)),
             (.starting, .startFeed(let key, let grants)),
             (.failed, .startFeed(let key, let grants)),
             (.ended, .startFeed(let key, let grants)):
            let token = nextToken()
            state = .running(key: key, token: token, grants: grants)
            return [.openFeed(token: token)]

        case (.running, .startFeed(let key, let grants)):
            let token = nextToken()
            state = .running(key: key, token: token, grants: grants)
            return [.cancelFeed, .openFeed(token: token)]

        case (.running(let key, let token, let existing), .grantsChanged(let updated)):
            guard updated != existing else { return [] }
            state = .running(key: key, token: token, grants: updated)
            return [.reopenFeed(updated)]

        case (.idle, .grantsChanged), (.starting, .grantsChanged),
             (.failed, .grantsChanged), (.ended, .grantsChanged):
            return []

        case (.running(let key, let current, _), .feedEnded(let token)):
            guard current == token else { return [] }
            state = .ended(key: key)
            return [.clearModel]

        case (.idle, .feedEnded), (.starting, .feedEnded), (.failed, .feedEnded), (.ended, .feedEnded):
            return []

        case (.running(let key, _, _), .stop):
            state = .ended(key: key)
            return [.cancelFeed, .clearModel]

        case (.idle, .stop), (.starting, .stop), (.failed, .stop), (.ended, .stop):
            state = .idle
            return [.clearModel]
        }
    }
}

/// Exclusive push destinations over a durable Bot chat (`bots-chat-route`).
enum AidenBotChatPushRoute: Hashable, Sendable {
    case profile(opens: AidenBotProfilePage?)
    case settings(AidenBotAdvancedPage)
}

/// Exclusive modal sheets over a durable Bot chat (`bots-chat-route`),
/// including the session-sheet dismissal handoff so follow-up sheets or pushes
/// open only once the session sheet has finished dismissing.
struct AidenBotChatSheetMachine<FilesGrant: Equatable>: Equatable {
    enum State: Equatable {
        case none
        case session
        case leavingSession(then: AidenSessionAction)
        case files(FilesGrant)
        case peerExchange(String)
    }

    enum Event: Equatable {
        case openSession
        case chooseSessionAction(AidenSessionAction)
        case sessionDismissed
        case openFiles(FilesGrant)
        case openPeerExchange(String)
        case dismissModal
    }

    enum Effect: Equatable {
        case runSessionAction(AidenSessionAction)
    }

    private(set) var state: State = .none

    var isShowingSession: Bool {
        if case .session = state { return true }
        return false
    }

    var filesGrant: FilesGrant? {
        if case .files(let grant) = state { return grant }
        return nil
    }

    var peerExchangeID: String? {
        if case .peerExchange(let id) = state { return id }
        return nil
    }

    var hasActiveModal: Bool {
        switch state {
        case .none: false
        case .session, .leavingSession, .files, .peerExchange: true
        }
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (state, event) {
        case (.none, .openSession):
            state = .session
            return []

        case (.session, .openSession):
            return []

        case (.leavingSession, .openSession), (.files, .openSession), (.peerExchange, .openSession):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []

        case (.session, .chooseSessionAction(let action)):
            state = .leavingSession(then: action)
            return []

        case (.none, .chooseSessionAction), (.leavingSession, .chooseSessionAction),
             (.files, .chooseSessionAction), (.peerExchange, .chooseSessionAction):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []

        case (.session, .sessionDismissed):
            state = .none
            return []

        case (.leavingSession(let action), .sessionDismissed):
            state = .none
            return [.runSessionAction(action)]

        case (.none, .sessionDismissed), (.files, .sessionDismissed), (.peerExchange, .sessionDismissed):
            return []

        case (.none, .openFiles(let grant)):
            state = .files(grant)
            return []

        case (.session, .openFiles), (.leavingSession, .openFiles),
             (.files, .openFiles), (.peerExchange, .openFiles):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []

        case (.none, .openPeerExchange(let id)):
            state = .peerExchange(id)
            return []

        case (.session, .openPeerExchange), (.leavingSession, .openPeerExchange),
             (.files, .openPeerExchange), (.peerExchange, .openPeerExchange):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []

        case (.files, .dismissModal), (.peerExchange, .dismissModal), (.session, .dismissModal):
            state = .none
            return []

        case (.none, .dismissModal), (.leavingSession, .dismissModal):
            return []
        }
    }
}

extension AidenBotChatSheetMachine.State: Sendable where FilesGrant: Sendable {}
extension AidenBotChatSheetMachine.Event: Sendable where FilesGrant: Sendable {}
extension AidenBotChatSheetMachine: Sendable where FilesGrant: Sendable {}
