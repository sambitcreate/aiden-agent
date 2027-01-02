import Foundation

/// The one workspace file that is open: what shows, the read bringing another,
/// and the save that is out. What the person types isn't here; the model keeps
/// it beside this and is told when to change it.
struct AidenWorkspaceDocumentMachine: Equatable, Sendable {
    typealias Token = Int

    enum Page: Equatable, Sendable {
        case closed
        /// Each file shown, and each time the same one is shown again, has its
        /// own `opening`, so an answer for an earlier one is told apart.
        case open(opening: Token, AidenWorkspaceFileDocument, isSavedCopy: Bool)
    }

    enum Read: Equatable, Sendable {
        case idle
        case reading(Token)
    }

    enum Save: Equatable, Sendable {
        case idle
        case saving(Token, opening: Token, sent: String)
        /// The Mac has a newer version than the one on screen.
        case conflicted
    }

    struct State: Equatable, Sendable {
        var page: Page = .closed
        var read: Read = .idle
        var save: Save = .idle
    }

    enum SaveFailure: Equatable, Sendable {
        case conflict
        case refused
        case cancelled
    }

    enum Event: Equatable, Sendable {
        case open
        case readSavedCopy(Token, AidenWorkspaceFileDocument)
        case readLive(Token, AidenWorkspaceFileDocument)
        case readEnded(Token)
        case save(draft: String)
        case saved(Token, AidenWorkspaceFileDocument)
        case saveFailed(Token, SaveFailure)
    }

    enum Effect: Equatable, Sendable {
        case read(Token)
        /// Put these words in the editor.
        case setDraft(String)
        /// The Mac has `sent`. Show its copy of it, unless more was typed since.
        case settleDraft(sent: String, saved: String)
        case write(Token, AidenWorkspaceFileDocument)
        /// The save of the file on screen failed, so its page says so.
        case showSaveFailure(SaveFailure)
    }

    private(set) var state = State()
    private var lastToken: Token = 0

    var document: AidenWorkspaceFileDocument? {
        if case .open(_, let document, _) = state.page { return document }
        return nil
    }

    var isSavedCopy: Bool {
        if case .open(_, _, isSavedCopy: true) = state.page { return true }
        return false
    }

    var isSaving: Bool {
        if case .saving = state.save { return true }
        return false
    }

    func isReading(_ token: Token) -> Bool { state.read == .reading(token) }

    mutating func handle(_ event: Event) -> [Effect] {
        switch event {
        case .open:
            let token = next()
            state.read = .reading(token)
            return [.read(token)]

        case .readSavedCopy(let token, let document):
            guard isReading(token) else { return [] }
            show(document, isSavedCopy: true)
            return [.setDraft(document.content)]

        case .readLive(let token, let document):
            guard isReading(token) else { return [] }
            state.read = .idle
            show(document, isSavedCopy: false)
            return [.setDraft(document.content)]

        case .readEnded(let token):
            if isReading(token) { state.read = .idle }
            return []

        case .save(let draft):
            switch (state.page, state.save) {
            case (.open(let opening, let document, isSavedCopy: false), .idle),
                 (.open(let opening, let document, isSavedCopy: false), .conflicted):
                let token = next()
                state.save = .saving(token, opening: opening, sent: draft)
                return [.write(token, document)]
            case (.closed, _), (.open(_, _, isSavedCopy: true), _), (.open, .saving):
                AidenMachineTrace.refused(event, in: state.save, by: Self.self)
                return []
            }

        case .saved(let token, let document):
            guard case .saving(token, let saving, let sent) = state.save else { return [] }
            state.save = .idle
            guard case .open(let opening, _, _) = state.page, opening == saving else { return [] }
            state.page = .open(opening: opening, document, isSavedCopy: false)
            return [.settleDraft(sent: sent, saved: document.content)]

        case .saveFailed(let token, let failure):
            guard case .saving(token, let saving, _) = state.save else { return [] }
            guard case .open(let opening, _, _) = state.page, opening == saving else {
                state.save = .idle
                return []
            }
            state.save = failure == .conflict ? .conflicted : .idle
            return failure == .cancelled ? [] : [.showSaveFailure(failure)]
        }
    }

    private mutating func show(_ document: AidenWorkspaceFileDocument, isSavedCopy: Bool) {
        state.page = .open(opening: next(), document, isSavedCopy: isSavedCopy)
        if state.save == .conflicted { state.save = .idle }
    }

    private mutating func next() -> Token {
        lastToken += 1
        return lastToken
    }
}
