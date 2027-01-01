import Foundation

/// Profile's read of its Bot. The Bot itself is kept beside this, under the
/// person's unsent edits.
struct AidenBotProfileLoadMachine: Equatable, Sendable {
    typealias Token = UInt64

    enum Refresh: Equatable, Sendable {
        case none
        /// The Mac couldn't be read, so the saved Bot shows.
        case offline
        case reading(Token, wasOffline: Bool)
        /// An edit is on its way, which a read would only race: it waits.
        case due(wasOffline: Bool)
    }

    enum State: Equatable, Sendable {
        /// Nothing to show yet. Nil once its read was called off.
        case cold(Token?)
        case shown(Refresh)
        case failed(String)
    }

    enum Event: Equatable, Sendable {
        /// Another pairing's page, or its first.
        case startedOver
        case asked(isSaving: Bool)
        case savedCopyShown(Token)
        case loaded(Token)
        /// The answer came while an edit was on its way.
        case overtaken(Token)
        case failed(Token, String)
        case stopped(Token)
        case savesEnded
    }

    enum Effect: Equatable, Sendable {
        case read(Token)
    }

    private(set) var state: State = .cold(nil)
    private var lastToken: Token = 0

    var isCold: Bool {
        if case .cold = state { return true }
        return false
    }

    var failure: String? {
        if case .failed(let message) = state { return message }
        return nil
    }

    /// The saved Bot shows because the Mac couldn't be read.
    var isOffline: Bool {
        if case .shown(let refresh) = state { return refresh.isOffline }
        return false
    }

    func isCurrent(_ token: Token) -> Bool {
        switch state {
        case .cold(token), .shown(.reading(token, _)): true
        case .cold, .shown, .failed: false
        }
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (event, state) {
        case (.startedOver, _):
            state = .cold(nil)
            return []

        case (.asked(isSaving: true), .shown(let refresh)):
            state = .shown(.due(wasOffline: refresh.isOffline))
            return []
        case (.asked, .cold), (.asked, .failed):
            lastToken += 1
            state = .cold(lastToken)
            return [.read(lastToken)]
        case (.asked(isSaving: false), .shown(let refresh)):
            return [read(over: refresh)]

        case (.savedCopyShown(let token), .cold(let current)) where current == token:
            state = .shown(.reading(token, wasOffline: false))
            return []
        case (.loaded(let token), .cold) where isCurrent(token), (.loaded(let token), .shown) where isCurrent(token):
            state = .shown(.none)
            return []
        case (.overtaken(let token), .shown(.reading(let current, let wasOffline))) where current == token:
            state = .shown(.due(wasOffline: wasOffline))
            return []
        case (.failed(let token, let message), .cold(let current)) where current == token:
            state = .failed(message)
            return []
        case (.failed(let token, _), .shown(.reading(let current, _))) where current == token:
            state = .shown(.offline)
            return []
        case (.stopped(let token), .cold(let current)) where current == token:
            state = .cold(nil)
            return []
        case (.stopped(let token), .shown(.reading(let current, let wasOffline))) where current == token:
            state = .shown(wasOffline ? .offline : .none)
            return []
        case (.savedCopyShown, _), (.loaded, _), (.overtaken, _), (.failed, _), (.stopped, _):
            return []

        case (.savesEnded, .shown(let refresh)):
            guard case .due = refresh else { return [] }
            return [read(over: refresh)]
        case (.savesEnded, .cold), (.savesEnded, .failed):
            return []
        }
    }

    private mutating func read(over refresh: Refresh) -> Effect {
        lastToken += 1
        state = .shown(.reading(lastToken, wasOffline: refresh.isOffline))
        return .read(lastToken)
    }
}

extension AidenBotProfileLoadMachine.Refresh {
    var isOffline: Bool {
        switch self {
        case .none: false
        case .offline: true
        case .reading(_, let wasOffline), .due(let wasOffline): wasOffline
        }
    }
}

/// A name, subtitle, look or instructions the page shows before the Mac has them.
struct AidenBotIdentityEdit: AidenPendingEdit {
    let patch: AidenBotIdentityPatch

    func applied(to bot: AidenBotDetail) -> AidenBotDetail { bot.applying(patch) }
}

/// A Pause or Resume whose answer was lost: the same change reuses its key.
struct AidenBotPauseAttempt: Equatable, Sendable {
    let pause: Bool
    let key: UUID
}

/// Pausing or resuming a Bot, which shows before the Mac answers.
struct AidenBotPauseMachine: Equatable, Sendable {
    enum State: Equatable, Sendable {
        /// An attempt that may have arrived is kept for the same change again.
        case idle(retry: AidenBotPauseAttempt?)
        case changing(AidenBotPauseAttempt)
        /// The Mac took it. It shows until a read of the Bot says it too.
        case confirmed(Bool)
    }

    enum Event: Equatable, Sendable {
        case asked(pause: Bool, key: UUID)
        case accepted(UUID)
        case failed(UUID, mayHaveArrived: Bool)
        case botRead
        case startedOver
    }

    enum Effect: Equatable, Sendable {
        case send(AidenBotPauseAttempt)
    }

    private(set) var state: State = .idle(retry: nil)

    /// What shows in place of what the Bot was last read as.
    var shown: Bool? {
        switch state {
        case .idle: nil
        case .changing(let attempt): attempt.pause
        case .confirmed(let paused): paused
        }
    }

    var isChanging: Bool {
        if case .changing = state { return true }
        return false
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (event, state) {
        case (.asked(let pause, let key), .idle(let retry)):
            if let retry, retry.pause == pause { return [send(retry)] }
            return [send(AidenBotPauseAttempt(pause: pause, key: key))]
        case (.asked(let pause, let key), .confirmed):
            return [send(AidenBotPauseAttempt(pause: pause, key: key))]
        case (.asked, .changing):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []

        case (.accepted(let key), .changing(let attempt)):
            if attempt.key == key { state = .confirmed(attempt.pause) }
            return []
        case (.failed(let key, let mayHaveArrived), .changing(let attempt)):
            if attempt.key == key { state = .idle(retry: mayHaveArrived ? attempt : nil) }
            return []
        case (.accepted, _), (.failed, _):
            return []

        case (.botRead, .confirmed):
            state = .idle(retry: nil)
            return []
        case (.botRead, .idle), (.botRead, .changing):
            return []

        case (.startedOver, _):
            state = .idle(retry: nil)
            return []
        }
    }

    private mutating func send(_ attempt: AidenBotPauseAttempt) -> Effect {
        state = .changing(attempt)
        return .send(attempt)
    }
}

/// A page over the Profile.
enum AidenBotProfilePage: Hashable, Sendable {
    case edit, advanced, memory, allowed
}

/// Which page is over the Profile, and the one it was opened for, which shows
/// once that page has something to show.
struct AidenBotProfileRouteMachine: Equatable, Sendable {
    enum State: Equatable, Sendable {
        case profile
        case page(AidenBotProfilePage)
    }

    enum Event: Equatable, Sendable {
        case opened(AidenBotProfilePage)
        case closed
        case ready(AidenBotProfilePage)
        /// The Mac no longer offers the page to this phone.
        case lost(AidenBotProfilePage)
        case startedOver
    }

    enum Effect: Equatable, Sendable {}

    private(set) var state: State = .profile
    private(set) var opensFirst: AidenBotProfilePage?

    init(opensFirst: AidenBotProfilePage? = nil) {
        self.opensFirst = opensFirst
    }

    var page: AidenBotProfilePage? {
        if case .page(let page) = state { return page }
        return nil
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (event, state) {
        case (.opened(let page), _):
            state = .page(page)
            return []
        case (.closed, _):
            state = .profile
            return []
        case (.ready(let page), .profile):
            guard opensFirst == page else { return [] }
            opensFirst = nil
            state = .page(page)
            return []
        // The person went somewhere else first.
        case (.ready(let page), .page):
            if opensFirst == page { opensFirst = nil }
            return []
        case (.lost(let lost), .page(let page)):
            if page == lost { state = .profile }
            return []
        // Advanced starts over by itself, under the new pairing.
        case (.startedOver, .page(.advanced)):
            return []
        case (.startedOver, .page(.edit)), (.startedOver, .page(.memory)), (.startedOver, .page(.allowed)):
            state = .profile
            return []
        case (.lost, .profile), (.startedOver, .profile):
            return []
        }
    }
}
