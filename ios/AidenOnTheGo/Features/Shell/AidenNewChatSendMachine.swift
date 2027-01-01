import Foundation

/// A new-chat composer's Sends that are still making a chat, and the one line under the
/// composer that says how the last of them went.
struct AidenNewChatSendMachine: Equatable, Sendable {
    struct Send: Equatable, Sendable, Identifiable {
        let id: UUID
        let prompt: String
        /// The computer's name as the person saw it when they sent.
        let machine: String?
        var files: [AidenNewChatFile] = []
        var place: Place?
    }

    /// Where the chat was to start, so a retry starts from the same choices.
    struct Place: Equatable, Sendable {
        let instanceId: String
        var folder: String?
        var newWorkspace: AidenNewWorkspaceChoice?
        var inNewWorktree = false
    }

    /// What the line says once it isn't about a Send on its way.
    enum State: Equatable, Sendable {
        case quiet
        case noComputer
        /// The words are back in the field, with why.
        case gaveBack(Reason)
        /// A chat started while the person was elsewhere.
        case ready(AidenHostObjectID)
    }

    enum Reason: Equatable, Sendable {
        case needsChoice
        /// The message says why, unless the app already did.
        case failed(String?)
    }

    enum Event: Equatable, Sendable {
        case sent(Send)
        case foundNoComputer
        case started(UUID, AidenHostObjectID, isOnHome: Bool)
        case refused(UUID, Reason)
        /// The person typed words into the field.
        case typed
        case openedReady
    }

    enum Effect: Equatable, Sendable {
        case open(AidenHostObjectID)
        case giveBack(Send)
        /// A chat has the words now, so they leave the saved draft at once.
        case save
    }

    private(set) var state: State = .quiet
    /// Oldest first.
    private(set) var inFlight: [Send] = []
    /// The newest Send: only it may move the person to its chat.
    private var latest: UUID?

    mutating func handle(_ event: Event) -> [Effect] {
        switch event {
        case .sent(let send):
            state = .quiet
            inFlight.append(send)
            latest = send.id
            return []
        case .foundNoComputer:
            state = .noComputer
            return []
        case .started(let id, let chat, let isOnHome):
            guard land(id) != nil else { return [] }
            if latest == id, isOnHome { return [.save, .open(chat)] }
            // Words still waiting in the field keep their reason.
            switch state {
            case .quiet, .noComputer, .ready: state = .ready(chat)
            case .gaveBack: break
            }
            return [.save]
        case .refused(let id, let reason):
            guard let send = land(id) else { return [] }
            state = .gaveBack(reason)
            return [.giveBack(send)]
        case .typed:
            state = .quiet
            return []
        case .openedReady:
            guard case .ready(let chat) = state else {
                AidenMachineTrace.refused(event, in: state, by: Self.self)
                return []
            }
            state = .quiet
            return [.open(chat)]
        }
    }

    private mutating func land(_ id: UUID) -> Send? {
        guard let index = inFlight.firstIndex(where: { $0.id == id }) else { return nil }
        return inFlight.remove(at: index)
    }
}
