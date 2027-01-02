import Foundation

/// Finding the chat a route points at: what the screen shows, and whether a
/// load is out. Only the newest load is heard.
struct AidenChatRouteMachine: Equatable, Sendable {
    enum Shown: Equatable, Sendable {
        case loading
        case ready(AidenChat, owner: AidenRemoteRequestContext)
        /// A Bot's chat. Sending needs the Bot's own health check, so it belongs
        /// on a `.bot` route for this Bot.
        case botChat(AidenHostObjectID)
        case unavailable(String)
    }

    enum State: Equatable, Sendable {
        /// Nothing is out. Still `.loading`, it waits for its computer to connect.
        case settled(Shown)
        /// What showed before stays until the load has something to say.
        case loading(UUID, over: Shown)
    }

    enum Event: Equatable, Sendable {
        /// The chat's computer connected, or stopped.
        case connectionChanged(load: UUID)
        /// The screen appeared, for the first time or again.
        case appeared(load: UUID)
        /// Nil when the computer is still connecting, and so can't say.
        case found(UUID, Shown?)
    }

    enum Effect: Equatable, Sendable {
        /// In place of any load already out.
        case load(UUID)
    }

    private(set) var state: State = .settled(.loading)

    var shown: Shown {
        switch state {
        case .settled(let shown), .loading(_, over: let shown): shown
        }
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (state, event) {
        // An open chat keeps itself up to date.
        case (.settled(.ready), .connectionChanged), (.settled(.ready), .appeared):
            return []
        // The first appearance comes right after the connection's own load.
        // Replacing it would ask the computer for the chat twice.
        case (.loading, .appeared):
            return []
        case (.settled(let shown), .connectionChanged(let load)), (.settled(let shown), .appeared(let load)),
             (.loading(_, over: let shown), .connectionChanged(let load)):
            state = .loading(load, over: shown)
            return [.load(load)]
        case (.loading(let current, over: let shown), .found(let load, let found)) where load == current:
            state = .settled(found ?? shown)
            return []
        // A replaced load, heard late.
        case (.loading, .found), (.settled, .found):
            return []
        }
    }
}
