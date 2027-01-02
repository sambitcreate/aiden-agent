import Foundation

/// The microphone or camera a shortcut, a widget or a link asked a chat to
/// open with. It waits only for that chat's screen: going anywhere else ends
/// it, so neither opens on a later visit.
struct AidenChatLaunchMachine: Equatable, Sendable {
    enum Action: Equatable, Sendable {
        case voice, camera
    }

    enum State: Equatable, Sendable {
        case idle
        case waiting(AidenHostObjectID, Action)
    }

    enum Event: Equatable, Sendable {
        case asked(AidenHostObjectID, Action)
        /// The person, or a link, went to some other screen.
        case wentElsewhere
        /// The chat's screen has gone, started or not.
        case closed(AidenHostObjectID)
    }

    private(set) var state: State = .idle

    func chat(starting action: Action) -> AidenHostObjectID? {
        guard case .waiting(let chat, action) = state else { return nil }
        return chat
    }

    mutating func handle(_ event: Event) {
        switch (state, event) {
        case (_, .asked(let chat, let action)):
            state = .waiting(chat, action)
        case (_, .wentElsewhere):
            state = .idle
        case (.waiting(let waiting, _), .closed(let chat)):
            if waiting == chat { state = .idle }
        // Every chat's screen says when it goes, asked for or not.
        case (.idle, .closed):
            break
        }
    }
}
