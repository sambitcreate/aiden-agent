import Foundation

/// Settings' Memory switch for one computer: read, flipped, then saved.
struct AidenMemorySwitchMachine: Equatable, Sendable {
    typealias Token = Int

    enum State: Equatable, Sendable {
        /// No computer has been opened yet.
        case closed
        case loading
        case unavailable(String)
        case shown(AidenMemorySettings, message: String?)
        /// `wanted` shows until the computer answers.
        case saving(Token, AidenMemorySettings, wanted: Bool)
    }

    enum Event: Equatable, Sendable {
        /// The page is on this computer, which may be the same one again.
        case open(String?)
        case load
        /// The computer can't be asked right now.
        case notConnected(String)
        case loaded(Token, AidenMemorySettings)
        case loadFailed(Token, String)
        case loadCancelled(Token)
        case flip(Bool)
        /// A flip with no computer to send it to: the switch stays, and says why.
        case cannotSave(String)
        case saved(Token, AidenMemorySettings)
        /// The request ended before an answer, so the computer may have saved it.
        case saveUnanswered(Token)
        /// What the computer says it holds after that, or nil if it wasn't reached.
        case checked(Token, AidenMemorySettings?)
        case refused(Token, String)
    }

    enum Effect: Equatable, Sendable {
        case read(Token)
        case save(Token, revision: String, enabled: Bool)
        case check(Token)
    }

    private(set) var state: State = .closed
    private var computer: String?
    /// The read that is out. A flip drops it: its answer is older than the flip.
    private var reading: Token?
    private var lastToken: Token = 0

    var settings: AidenMemorySettings? {
        switch state {
        case .closed, .loading, .unavailable: nil
        case .shown(let settings, _), .saving(_, let settings, _): settings
        }
    }

    var wanted: Bool? {
        if case .saving(_, _, let wanted) = state { return wanted }
        return nil
    }

    var message: String? {
        switch state {
        case .closed, .loading, .saving: nil
        case .unavailable(let message): message
        case .shown(_, let message): message
        }
    }

    private mutating func token() -> Token {
        lastToken += 1
        return lastToken
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (state, event) {
        case (.closed, .open(let id)):
            computer = id
            state = .loading
            return []
        case (.loading, .open(let id)), (.unavailable, .open(let id)), (.shown, .open(let id)), (.saving, .open(let id)):
            guard id != computer else { return [] }
            computer = id
            reading = nil
            state = .loading
            return []

        case (.loading, .load), (.unavailable, .load), (.shown, .load):
            let token = token()
            reading = token
            return [.read(token)]
        case (.saving, .load):
            // The save's answer is newer than a read.
            return []

        case (.loading, .notConnected(let message)), (.unavailable, .notConnected(let message)):
            state = .unavailable(message)
            return []
        case (.shown, .notConnected), (.saving, .notConnected):
            return []

        case (.loading, .loaded(let token, let settings)), (.unavailable, .loaded(let token, let settings)),
             (.shown, .loaded(let token, let settings)):
            guard token == reading else { return [] }
            reading = nil
            state = .shown(settings, message: nil)
            return []
        case (.loading, .loadFailed(let token, let message)), (.unavailable, .loadFailed(let token, let message)):
            guard token == reading else { return [] }
            reading = nil
            state = .unavailable(message)
            return []
        case (.shown, .loadFailed(let token, _)):
            // A failed re-read keeps the value already on screen.
            if token == reading { reading = nil }
            return []
        case (.loading, .loadCancelled(let token)), (.unavailable, .loadCancelled(let token)), (.shown, .loadCancelled(let token)):
            if token == reading { reading = nil }
            return []
        case (.saving, .loaded), (.saving, .loadFailed), (.saving, .loadCancelled),
             (.closed, .loaded), (.closed, .loadFailed), (.closed, .loadCancelled):
            return []

        case (.shown(let settings, _), .flip(let enabled)) where settings.enabled != enabled:
            let token = token()
            reading = nil
            state = .saving(token, settings, wanted: enabled)
            return [.save(token, revision: settings.revision, enabled: enabled)]
        case (.shown(let settings, _), .cannotSave(let message)):
            state = .shown(settings, message: message)
            return []
        case (.closed, .flip), (.loading, .flip), (.unavailable, .flip), (.shown, .flip), (.saving, .flip),
             (.closed, .load), (.closed, .notConnected), (.closed, .cannotSave), (.loading, .cannotSave),
             (.unavailable, .cannotSave), (.saving, .cannotSave):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []

        case (.saving(let current, _, _), .saved(let token, let settings)):
            if token == current { state = .shown(settings, message: nil) }
            return []
        case (.saving(let current, _, _), .saveUnanswered(let token)):
            return token == current ? [.check(token)] : []
        case (.saving(let current, let before, _), .checked(let token, let fresh)):
            if token == current { state = .shown(fresh ?? before, message: nil) }
            return []
        case (.saving(let current, let before, _), .refused(let token, let message)):
            if token == current { state = .shown(before, message: message) }
            return []
        case (.closed, .saved), (.closed, .saveUnanswered), (.closed, .checked), (.closed, .refused),
             (.loading, .saved), (.loading, .saveUnanswered), (.loading, .checked), (.loading, .refused),
             (.unavailable, .saved), (.unavailable, .saveUnanswered), (.unavailable, .checked), (.unavailable, .refused),
             (.shown, .saved), (.shown, .saveUnanswered), (.shown, .checked), (.shown, .refused):
            return []
        }
    }
}
