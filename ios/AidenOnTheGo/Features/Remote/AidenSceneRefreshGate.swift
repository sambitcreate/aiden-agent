import SwiftUI

/// Decides when a scene-phase change should refetch remote state.
///
/// `.inactive` is transient and frequent: Control Center, Notification
/// Center, the app switcher, system alerts, and Face ID prompts all pass
/// through it while the app stays on screen and its streams stay open.
/// Refetching on every `.inactive` to `.active` bounce repeated the full
/// reconnect or chat reload for no new information. Only a return from
/// `.background`, where streams are suspended and state can go stale,
/// requires a refresh.
struct AidenSceneRefreshGate: Equatable {
    enum Action: Equatable {
        /// Refetch, then resume live observation.
        case refresh
        /// Resume live observation without refetching.
        case resume
        /// Suspend live observation; the next activation refreshes.
        case suspend
        /// Transient phase; leave everything running.
        case none
    }

    private(set) var needsRefresh: Bool

    /// `refreshOnFirstActivation` is false when the caller already loads on
    /// appear, and true when the first `.active` transition performs the load.
    init(refreshOnFirstActivation: Bool) {
        needsRefresh = refreshOnFirstActivation
    }

    mutating func transition(to phase: ScenePhase) -> Action {
        switch phase {
        case .background:
            needsRefresh = true
            return .suspend
        case .active:
            guard needsRefresh else { return .resume }
            needsRefresh = false
            return .refresh
        default:
            return .none
        }
    }
}

/// The app-level foreground reconnect in `ContentView`: returning from the
/// background holds back external new-chat links until the active machine's
/// reconnect finishes, fenced by an attempt counter so a stale reconnect from
/// before another background/foreground cycle cannot end the current one early.
struct AidenSceneForegroundRefreshMachine: Equatable, Sendable {
    enum Phase: Equatable, Sendable {
        case active, inactive, background

        init(_ phase: ScenePhase) {
            switch phase {
            case .active: self = .active
            case .inactive: self = .inactive
            case .background: self = .background
            @unknown default: self = .inactive
            }
        }
    }

    enum State: Equatable, Sendable {
        case background
        case refreshing(attempt: UInt64)
        case active
        case inactive(refreshAttempt: UInt64?)
    }

    enum Event: Equatable, Sendable {
        case phaseChanged(Phase, needsPairing: Bool)
        case refreshFinished(attempt: UInt64)
    }

    enum Effect: Equatable, Sendable {
        case startInbox
        case suspendInbox
        case foregroundScheduler
        case backgroundScheduler
        case reconnectActive(attempt: UInt64)
        case consumeWaitingLinks
        case invalidateLinks
        case markLiveActivitiesStale
    }

    private(set) var state: State
    private var lastAttempt: UInt64 = 0

    init(refreshOnFirstActivation: Bool = true) {
        state = refreshOnFirstActivation ? .background : .active
    }

    var isRefreshing: Bool {
        switch state {
        case .refreshing: true
        case .inactive(refreshAttempt: .some): true
        case .background, .active, .inactive(refreshAttempt: nil): false
        }
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (state, event) {
        case (.background, .phaseChanged(.active, let needsPairing)):
            if needsPairing {
                state = .active
                return [.startInbox, .foregroundScheduler]
            }
            lastAttempt &+= 1
            let attempt = lastAttempt
            state = .refreshing(attempt: attempt)
            return [.startInbox, .reconnectActive(attempt: attempt), .foregroundScheduler]
        case (.background, .phaseChanged(.inactive, _)), (.background, .phaseChanged(.background, _)):
            return []

        case (.refreshing(let attempt), .phaseChanged(.inactive, _)):
            state = .inactive(refreshAttempt: attempt)
            return []
        case (.refreshing, .phaseChanged(.background, _)):
            state = .background
            return [.suspendInbox, .backgroundScheduler, .invalidateLinks, .markLiveActivitiesStale]
        case (.refreshing, .phaseChanged(.active, _)):
            return []

        case (.active, .phaseChanged(.inactive, _)):
            state = .inactive(refreshAttempt: nil)
            return []
        case (.active, .phaseChanged(.background, _)):
            state = .background
            return [.suspendInbox, .backgroundScheduler, .invalidateLinks, .markLiveActivitiesStale]
        case (.active, .phaseChanged(.active, _)):
            return []

        case (.inactive(let attempt), .phaseChanged(.active, _)):
            if let attempt {
                state = .refreshing(attempt: attempt)
                return []
            }
            state = .active
            return [.consumeWaitingLinks]
        case (.inactive, .phaseChanged(.background, _)):
            state = .background
            return [.suspendInbox, .backgroundScheduler, .invalidateLinks, .markLiveActivitiesStale]
        case (.inactive, .phaseChanged(.inactive, _)):
            return []

        case (.refreshing(let current), .refreshFinished(let attempt)):
            guard attempt == current else { return [] }
            state = .active
            return [.consumeWaitingLinks]
        case (.inactive(refreshAttempt: let current?), .refreshFinished(let attempt)):
            guard attempt == current else { return [] }
            state = .inactive(refreshAttempt: nil)
            return []
        case (.background, .refreshFinished), (.active, .refreshFinished), (.inactive(refreshAttempt: nil), .refreshFinished):
            return []
        }
    }
}
