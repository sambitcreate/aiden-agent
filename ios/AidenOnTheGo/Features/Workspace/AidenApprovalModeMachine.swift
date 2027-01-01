import Foundation

/// The computer's approval mode: read, then changed here. A choice drops the
/// read that is out, since its answer is from before the choice.
struct AidenApprovalModeMachine: Equatable, Sendable {
    typealias Token = Int

    enum State: Equatable, Sendable {
        case unread
        case reading(Token, over: AidenApprovalModeView?)
        case ready(AidenApprovalModeView)
        /// Nothing has been read, and the last try failed.
        case unreadable
        case saving(Token, AidenApprovalMode, from: AidenApprovalModeView)
    }

    enum Event: Equatable, Sendable {
        case load
        case loaded(Token, AidenApprovalModeView)
        case loadFailed(Token)
        case loadCancelled(Token)
        case choose(AidenApprovalMode)
        case saved(Token, AidenApprovalModeView)
        case refused(Token)
    }

    enum Effect: Equatable, Sendable {
        case read(Token)
        case save(Token, AidenApprovalMode)
    }

    private(set) var state: State = .unread
    private var lastToken: Token = 0

    /// What the page shows: the choice being saved, else what was last read.
    var shown: AidenApprovalModeView? {
        switch state {
        case .unread, .unreadable: nil
        case .reading(_, let last): last
        case .ready(let view): view
        case .saving(_, let mode, let from): AidenApprovalModeView(mode: mode, autoAvailable: from.autoAvailable)
        }
    }

    var isSaving: Bool {
        if case .saving = state { return true }
        return false
    }

    func isReading(_ token: Token) -> Bool {
        if case .reading(token, _) = state { return true }
        return false
    }

    private mutating func token() -> Token {
        lastToken += 1
        return lastToken
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (state, event) {
        case (.unread, .load), (.unreadable, .load), (.ready, .load), (.reading, .load):
            let token = token()
            state = .reading(token, over: shown)
            return [.read(token)]
        case (.saving, .load):
            // The save's answer is the whole setting, and newer than a read.
            return []

        case (.reading(let current, _), .loaded(let token, let view)):
            if token == current { state = .ready(view) }
            return []
        case (.reading(let current, let last), .loadFailed(let token)):
            if token == current { state = last.map(State.ready) ?? .unreadable }
            return []
        case (.reading(let current, let last), .loadCancelled(let token)):
            if token == current { state = last.map(State.ready) ?? .unread }
            return []
        case (.unread, .loaded), (.unread, .loadFailed), (.unread, .loadCancelled),
             (.ready, .loaded), (.ready, .loadFailed), (.ready, .loadCancelled),
             (.unreadable, .loaded), (.unreadable, .loadFailed), (.unreadable, .loadCancelled),
             (.saving, .loaded), (.saving, .loadFailed), (.saving, .loadCancelled):
            return []

        case (.ready(let view), .choose(let mode)), (.reading(_, let view?), .choose(let mode)):
            guard view.mode != mode, mode != .auto || view.autoAvailable else {
                AidenMachineTrace.refused(event, in: state, by: Self.self)
                return []
            }
            let token = token()
            state = .saving(token, mode, from: view)
            return [.save(token, mode)]
        case (.unread, .choose), (.unreadable, .choose), (.reading(_, nil), .choose), (.saving, .choose):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []

        case (.saving(let current, _, _), .saved(let token, let view)):
            if token == current { state = .ready(view) }
            return []
        case (.saving(let current, _, let from), .refused(let token)):
            if token == current { state = .ready(from) }
            return []
        case (.unread, .saved), (.unread, .refused), (.ready, .saved), (.ready, .refused),
             (.reading, .saved), (.reading, .refused), (.unreadable, .saved), (.unreadable, .refused):
            return []
        }
    }
}
