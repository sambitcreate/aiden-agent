import Foundation

/// Whether a chat's screen is unseen, showing, being rebuilt by a fold or
/// layout swap, awaiting its rebuilt view, hidden while still on a tab, or
/// gone. Pure transition logic owned by `AidenChatScreen`.
struct AidenChatScreenLifetimeMachine: Equatable, Sendable {
    typealias Token = UInt64

    enum State: Equatable, Sendable {
        case unseen
        case showing(count: Int)
        case rebuilding(count: Int)
        case awaitingRebuiltView(token: Token)
        case hidden
        case left
    }

    enum Event: Equatable, Sendable {
        case appeared
        case rebuilding
        case disappeared(isKept: Bool)
        case backstopFired(token: Token, isKept: Bool)
        case pathsChecked(isKept: Bool)
    }

    enum Effect: Equatable, Sendable {
        case cancelBackstop
        case startBackstop(Token)
        case runHidden
        case runHeldHide
        case runLeft
    }

    private(set) var state: State = .unseen
    private var lastToken: Token = 0

    var isShowing: Bool {
        switch state {
        case .showing, .rebuilding: true
        case .unseen, .awaitingRebuiltView, .hidden, .left: false
        }
    }

    var isRebuilding: Bool {
        switch state {
        case .rebuilding, .awaitingRebuiltView: true
        case .unseen, .showing, .hidden, .left: false
        }
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (state, event) {
        case (.unseen, .appeared), (.hidden, .appeared), (.left, .appeared):
            state = .showing(count: 1)
            return []
        case (.showing(let count), .appeared):
            state = .showing(count: count + 1)
            return []
        case (.rebuilding(let count), .appeared):
            state = .showing(count: count + 1)
            return [.cancelBackstop]
        case (.awaitingRebuiltView, .appeared):
            state = .showing(count: 1)
            return [.cancelBackstop]

        case (.showing(let count), .rebuilding):
            state = .rebuilding(count: count)
            return []
        case (.rebuilding, .rebuilding), (.unseen, .rebuilding), (.awaitingRebuiltView, .rebuilding),
             (.hidden, .rebuilding), (.left, .rebuilding):
            return []

        case (.showing(let count), .disappeared(let isKept)):
            if count > 1 {
                state = .showing(count: count - 1)
                return []
            }
            if isKept {
                state = .hidden
                return [.runHidden]
            }
            state = .left
            return [.runHidden, .runLeft]
        case (.rebuilding(let count), .disappeared):
            if count > 1 {
                state = .rebuilding(count: count - 1)
                return []
            }
            lastToken += 1
            state = .awaitingRebuiltView(token: lastToken)
            return [.startBackstop(lastToken)]
        case (.unseen, .disappeared), (.awaitingRebuiltView, .disappeared),
             (.hidden, .disappeared), (.left, .disappeared):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []

        case (.awaitingRebuiltView(let current), .backstopFired(let token, let isKept)):
            guard current == token else { return [] }
            if isKept {
                state = .hidden
                return [.runHeldHide]
            }
            state = .left
            return [.runHeldHide, .runLeft]
        case (.unseen, .backstopFired), (.showing, .backstopFired), (.rebuilding, .backstopFired),
             (.hidden, .backstopFired), (.left, .backstopFired):
            return []

        case (.unseen, .pathsChecked(let isKept)), (.hidden, .pathsChecked(let isKept)):
            guard !isKept else { return [] }
            state = .left
            return [.runLeft]
        case (.showing, .pathsChecked), (.rebuilding, .pathsChecked),
             (.awaitingRebuiltView, .pathsChecked), (.left, .pathsChecked):
            return []
        }
    }
}

/// Pair 1 of `chat-detail-presentations`: workspace file sheet with its
/// optional initial file reference, held as one value so a stale reference
/// cannot outlive dismissal.
struct AidenWorkspaceFilePresentationMachine: Equatable, Sendable {
    enum State: Equatable, Sendable {
        case closed
        case open(reference: String?)
    }

    enum Event: Equatable, Sendable {
        case open(reference: String?)
        case dismiss
    }

    private(set) var state: State = .closed

    var isPresented: Bool {
        if case .open = state { return true }
        return false
    }

    var reference: String? {
        if case .open(let reference) = state { return reference }
        return nil
    }

    mutating func handle(_ event: Event) {
        switch (state, event) {
        case (.closed, .open(let reference)), (.open, .open(let reference)):
            state = .open(reference: reference)
        case (.open, .dismiss):
            state = .closed
        case (.closed, .dismiss):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
        }
    }
}

/// Pair 2 of `chat-detail-presentations`: rename alert and its draft title.
struct AidenRenamePromptMachine: Equatable, Sendable {
    enum State: Equatable, Sendable {
        case closed
        case editing(title: String)
    }

    enum Event: Equatable, Sendable {
        case begin(title: String)
        case edit(String)
        case dismiss
    }

    private(set) var state: State = .closed

    var isPresented: Bool {
        if case .editing = state { return true }
        return false
    }

    var title: String {
        if case .editing(let title) = state { return title }
        return ""
    }

    var trimmedTitle: String? {
        guard case .editing(let title) = state else { return nil }
        let trimmed = title.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? nil : trimmed
    }

    mutating func handle(_ event: Event) {
        switch (state, event) {
        case (.closed, .begin(let title)), (.editing, .begin(let title)):
            state = .editing(title: title)
        case (.editing, .edit(let title)):
            state = .editing(title: title)
        case (.closed, .edit):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
        case (.editing, .dismiss):
            state = .closed
        case (.closed, .dismiss):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
        }
    }
}
