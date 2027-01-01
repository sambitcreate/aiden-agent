import Foundation

/// A Bot and what it can use, for one chat: a saved copy first, then what the
/// computer says. Only the computer's own answer can open Files.
struct AidenBotChatToolsMachine: Equatable, Sendable {
    typealias Token = UInt64

    struct Shown: Equatable, Sendable {
        var bot: AidenBotDetail?
        var catalog: AidenBotCapabilityCatalog?
    }

    enum Settled: Equatable, Sendable {
        case none
        case saved(Shown)
        case live(AidenBotDetail, AidenBotCapabilityCatalog, AidenRemoteRequestContext)
        case failed(String, last: Shown)
    }

    enum State: Equatable, Sendable {
        case settled(Settled)
        case loading(Token, over: Settled)
    }

    enum Event: Equatable, Sendable {
        case asked
        case savedCopy(Token, Shown)
        case loaded(Token, AidenBotDetail, AidenBotCapabilityCatalog, AidenRemoteRequestContext)
        case failed(Token, String)
        /// Called off, which is not a failure: what showed stands.
        case stopped(Token)
        case revoked(Token)
        case reset
    }

    enum Effect: Equatable, Sendable {
        case read(Token)
    }

    private(set) var state: State = .settled(.none)
    private var lastToken: Token = 0

    private var settled: Settled {
        switch state {
        case .settled(let settled), .loading(_, let settled): settled
        }
    }

    var shown: Shown {
        switch settled {
        case .none: Shown()
        case .saved(let shown), .failed(_, let shown): shown
        case .live(let bot, let catalog, _): Shown(bot: bot, catalog: catalog)
        }
    }

    /// The pairing the computer's answer came from.
    var liveContext: AidenRemoteRequestContext? {
        if case .live(_, _, let context) = settled { return context }
        return nil
    }

    var isLoading: Bool {
        if case .loading = state { return true }
        return false
    }

    var failure: String? {
        if case .settled(.failed(let message, _)) = state { return message }
        return nil
    }

    func isCurrent(_ token: Token) -> Bool {
        if case .loading(token, _) = state { return true }
        return false
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (event, state) {
        case (.asked, _):
            lastToken += 1
            state = .loading(lastToken, over: settled)
            return [.read(lastToken)]

        case (.savedCopy(let token, let copy), .loading(let current, over: .live(let bot, let catalog, let context))) where current == token:
            state = .loading(token, over: .live(copy.bot ?? bot, copy.catalog ?? catalog, context))
            return []
        case (.savedCopy(let token, let copy), .loading(let current, let settled)) where current == token:
            var next = shown
            next.bot = copy.bot ?? next.bot
            next.catalog = copy.catalog ?? next.catalog
            switch settled {
            case .failed(let message, _): state = .loading(token, over: .failed(message, last: next))
            case .none, .saved, .live: state = .loading(token, over: .saved(next))
            }
            return []

        case (.loaded(let token, let bot, let catalog, let context), .loading(let current, _)) where current == token:
            state = .settled(.live(bot, catalog, context))
            return []
        case (.failed(let token, let message), .loading(let current, _)) where current == token:
            state = .settled(.failed(message, last: shown))
            return []
        case (.stopped(let token), .loading(let current, let settled)) where current == token:
            state = .settled(settled)
            return []
        case (.revoked(let token), .loading(let current, _)) where current == token:
            state = .settled(.none)
            return []
        case (.savedCopy, _), (.loaded, _), (.failed, _), (.stopped, _), (.revoked, _):
            return []

        case (.reset, _):
            state = .settled(.none)
            return []
        }
    }
}
