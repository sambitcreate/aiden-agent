import Foundation

/// Bots home's read of one computer's list. The Bots themselves are kept beside
/// it, so a read starting or ending changes no row.
struct AidenBotsHomeListMachine: Equatable, Sendable {
    typealias Token = UInt

    enum Reach: Equatable, Sendable {
        case connected, connecting, offline
    }

    /// What is said above the list.
    enum Note: Equatable, Sendable {
        case offline
        case partlyRead
        case notSavedOnPhone
        case couldNotRefresh
        case failed(String)
    }

    enum State: Equatable, Sendable {
        /// Bots is closed to this phone, or no computer is paired.
        case closed
        case reading(AidenBotsHomeScope, Token, Reach)
        /// Connecting with nothing saved is unsettled, not empty.
        case waiting(AidenBotsHomeScope)
        case settled(AidenBotsHomeScope, Note?)
    }

    enum Event: Equatable, Sendable {
        case closed
        case asked(AidenBotsHomeScope, Reach)
        /// Whether there is anything to show before the computer answers.
        case savedListRead(Token, hasList: Bool)
        case loaded(Token, Note?)
        case failed(Token, String, hasList: Bool)
    }

    enum Effect: Equatable, Sendable {
        /// Another computer's list, or none may be shown.
        case forgetList
        case read(Token)
    }

    private(set) var state: State = .closed
    private var lastToken: Token = 0

    var scope: AidenBotsHomeScope? {
        switch state {
        case .closed: nil
        case .reading(let scope, _, _), .waiting(let scope), .settled(let scope, _): scope
        }
    }

    /// With nothing saved, this is the skeleton.
    var isLoading: Bool {
        switch state {
        case .reading(_, _, .connected), .reading(_, _, .connecting), .waiting: true
        case .closed, .reading(_, _, .offline), .settled: false
        }
    }

    var note: Note? {
        if case .settled(_, let note) = state { return note }
        return nil
    }

    func isCurrent(_ token: Token) -> Bool {
        if case .reading(_, token, _) = state { return true }
        return false
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (event, state) {
        case (.closed, _):
            state = .closed
            return [.forgetList]

        case (.asked(let next, let reach), _):
            let effects: [Effect] = next == scope ? [] : [.forgetList]
            lastToken += 1
            state = .reading(next, lastToken, reach)
            return effects + [.read(lastToken)]

        case (.savedListRead(let token, let hasList), .reading(let scope, let current, let reach)) where current == token:
            switch reach {
            case .connected: break
            case .connecting: state = hasList ? .settled(scope, .offline) : .waiting(scope)
            case .offline: state = .settled(scope, hasList ? .offline : nil)
            }
            return []
        case (.loaded(let token, let note), .reading(let scope, let current, _)) where current == token:
            state = .settled(scope, note)
            return []
        case (.failed(let token, let message, let hasList), .reading(let scope, let current, _)) where current == token:
            state = .settled(scope, hasList ? .couldNotRefresh : .failed(message))
            return []
        case (.savedListRead, _), (.loaded, _), (.failed, _):
            return []
        }
    }
}

extension AidenBotsHomeListMachine.Note {
    var text: String {
        switch self {
        case .offline: "Offline — showing saved Bots"
        case .partlyRead: "Some Bot details couldn’t be refreshed. Showing the latest available data."
        case .notSavedOnPhone: "Bots loaded, but this iPhone couldn’t save them for offline use."
        case .couldNotRefresh: "Couldn’t refresh — showing saved Bots"
        case .failed(let message): message
        }
    }
}

/// Making a Bot from one of the computer's templates.
struct AidenBotTemplateStartMachine: Equatable, Sendable {
    struct Attempt: Equatable, Sendable {
        let scope: AidenBotsHomeScope
        let presetID: String
        let version: Int?
        /// The same attempt again is the same request to the computer.
        let key: UUID
    }

    enum State: Equatable, Sendable {
        /// An attempt that may have arrived is kept for another try.
        case idle(retry: Attempt?)
        case starting(Attempt)
        case failed(String, retry: Attempt?)
    }

    enum Event: Equatable, Sendable {
        case used(scope: AidenBotsHomeScope, presetID: String, version: Int?, key: UUID)
        case made(UUID)
        case failed(UUID, String, mayHaveArrived: Bool)
        /// Called off, or another computer is the one shown.
        case lapsed(UUID)
        /// Switched to another pairing or closed: drop any in-flight or kept retry.
        case scopeChanged
        /// A template's own Bot couldn't be opened.
        case couldNotOpen(String)
        /// The list was asked for again.
        case listRead
    }

    enum Effect: Equatable, Sendable {
        case make(Attempt)
    }

    private(set) var state: State = .idle(retry: nil)

    var isStarting: Bool {
        if case .starting = state { return true }
        return false
    }

    var message: String? {
        if case .failed(let message, _) = state { return message }
        return nil
    }

    private var retry: Attempt? {
        switch state {
        case .idle(let retry), .failed(_, let retry): retry
        case .starting: nil
        }
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (event, state) {
        case (.used(let scope, let presetID, let version, let key), .idle),
             (.used(let scope, let presetID, let version, let key), .failed):
            let attempt: Attempt
            if let retry, retry.scope == scope, retry.presetID == presetID, retry.version == version {
                attempt = retry
            } else {
                attempt = Attempt(scope: scope, presetID: presetID, version: version, key: key)
            }
            state = .starting(attempt)
            return [.make(attempt)]
        case (.used, .starting), (.couldNotOpen, .starting):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []

        case (.made(let key), .starting(let attempt)):
            if attempt.key == key { state = .idle(retry: nil) }
            return []
        case (.failed(let key, let message, let mayHaveArrived), .starting(let attempt)):
            if attempt.key == key { state = .failed(message, retry: mayHaveArrived ? attempt : nil) }
            return []
        case (.lapsed(let key), .starting(let attempt)):
            if attempt.key == key { state = .idle(retry: attempt) }
            return []
        case (.scopeChanged, _):
            state = .idle(retry: nil)
            return []
        case (.made, _), (.failed, _), (.lapsed, _):
            return []

        case (.couldNotOpen(let message), .idle), (.couldNotOpen(let message), .failed):
            state = .failed(message, retry: retry)
            return []
        case (.listRead, .failed(_, let retry)):
            state = .idle(retry: retry)
            return []
        case (.listRead, .idle), (.listRead, .starting):
            return []
        }
    }
}

/// The one sheet over Bots home.
enum AidenBotsHomeSheet: Identifiable, Equatable, Sendable {
    /// New Bot, or the Bot that couldn't be made, opened again by Try Again.
    case create(retrying: AidenBotCreateFlow.Failure?)
    /// Revision 61 (`bot:templates`): the Mac's templates, with their versions.
    case templates
    case profile(AidenBotSummary)
    /// Profile, opened straight to Memory or Edit from a row's menu.
    case memory(AidenBotSummary)
    case edit(AidenBotSummary)

    /// One for New Bot either way, or its page would be rebuilt as it sends.
    var id: String {
        switch self {
        case .create: "create"
        case .templates: "templates"
        case let .profile(bot): "profile-\(bot.id)"
        case let .memory(bot): "memory-\(bot.id)"
        case let .edit(bot): "edit-\(bot.id)"
        }
    }
}

struct AidenBotsHomeSheetMachine: Equatable, Sendable {
    enum State: Equatable, Sendable {
        case closed
        case open(AidenBotsHomeSheet)
    }

    enum Event: Equatable, Sendable {
        case opened(AidenBotsHomeSheet)
        /// New Bot sent its Bot, and closes next.
        case sent
        case closed
    }

    enum Effect: Equatable, Sendable {
        /// New Bot closed without sending: the Bot it was opened again for is let go.
        case letGo(AidenBotCreateFlow.Failure)
    }

    private(set) var state: State = .closed

    var sheet: AidenBotsHomeSheet? {
        if case .open(let sheet) = state { return sheet }
        return nil
    }

    var retrying: AidenBotCreateFlow.Failure? {
        if case .open(.create(let failure)) = state { return failure }
        return nil
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (event, state) {
        case (.opened(let sheet), .closed):
            state = .open(sheet)
            return []
        case (.opened(let sheet), .open):
            let effects = letGo
            state = .open(sheet)
            return effects

        case (.sent, .open(.create)):
            state = .open(.create(retrying: nil))
            return []
        // An earlier launch's Bot is sent again with no sheet up.
        case (.sent, .closed), (.sent, .open(.templates)), (.sent, .open(.profile)),
             (.sent, .open(.memory)), (.sent, .open(.edit)):
            return []

        case (.closed, .open):
            let effects = letGo
            state = .closed
            return effects
        case (.closed, .closed):
            return []
        }
    }

    private var letGo: [Effect] { retrying.map { [.letGo($0)] } ?? [] }
}
