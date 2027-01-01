import Foundation

/// One file from a Bot's chat: opening it, the person's words on top of what
/// the computer holds, and saving them.
struct AidenBotFileDocumentMachine: Equatable, Sendable {
    typealias Token = UInt64

    struct Editing: Equatable, Sendable {
        /// As the computer last gave it.
        var document: AidenWorkspaceFileDocument
        var draft: String

        var isDirty: Bool { document.content != draft }
    }

    enum Work: Equatable, Sendable {
        case reloading(Token)
        /// `sent` is what went out: words typed since are not part of it.
        case saving(Token, sent: String)
    }

    enum State: Equatable, Sendable {
        case closed
        case opening(Token, fileID: String)
        case editing(Editing, Work?)
    }

    struct Notice: Equatable, Sendable {
        let message: String
        /// The file changed on the computer since it was read.
        var offersReload = false
    }

    enum Event: Equatable, Sendable {
        case openAsked(fileID: String)
        case reloadAsked
        case read(Token, AidenWorkspaceFileDocument)
        case edited(String)
        case saveAsked
        case saved(Token, AidenWorkspaceFileDocument)
        case failed(Token, Notice)
        /// Called off, which is not a failure.
        case stopped(Token)
        case listFailed(Notice)
        case noticeDismissed
        case closed
        /// The computer no longer knows this phone.
        case accessEnded
    }

    enum Effect: Equatable, Sendable {
        case read(Token, fileID: String)
        case write(Token, AidenWorkspaceFileDocument, content: String)
    }

    private(set) var state: State = .closed
    private(set) var notice: Notice?
    private var lastToken: Token = 0

    var editing: Editing? {
        if case .editing(let editing, _) = state { return editing }
        return nil
    }

    var openingFileID: String? {
        if case .opening(_, let fileID) = state { return fileID }
        return nil
    }

    var isSaving: Bool {
        if case .editing(_, .saving) = state { return true }
        return false
    }

    func isCurrent(_ token: Token) -> Bool {
        switch state {
        case .opening(token, _), .editing(_, .reloading(token)), .editing(_, .saving(token, _)): true
        case .closed, .opening, .editing: false
        }
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (event, state) {
        // The file tapped last is the one that opens.
        case (.openAsked(let fileID), _):
            notice = nil
            let token = nextToken()
            state = .opening(token, fileID: fileID)
            return [.read(token, fileID: fileID)]

        case (.reloadAsked, .editing(let editing, nil)):
            notice = nil
            let token = nextToken()
            state = .editing(editing, .reloading(token))
            return [.read(token, fileID: editing.document.id)]

        case (.read(let token, let document), .opening(let current, _)) where current == token,
             (.read(let token, let document), .editing(_, .reloading(let current))) where current == token:
            state = .editing(Editing(document: document, draft: document.content), nil)
            return []

        case (.edited(let draft), .editing(var editing, let work)):
            editing.draft = draft
            state = .editing(editing, work)
            return []

        case (.saveAsked, .editing(let editing, nil)):
            notice = nil
            let token = nextToken()
            state = .editing(editing, .saving(token, sent: editing.draft))
            return [.write(token, editing.document, content: editing.draft)]

        case (.saved(let token, let document), .editing(let editing, .saving(let current, let sent))) where current == token:
            // Anything typed while it was on its way is still to be saved.
            let draft = editing.draft == sent ? document.content : editing.draft
            state = .editing(Editing(document: document, draft: draft), nil)
            return []

        case (.failed(let token, let notice), .opening(let current, _)) where current == token:
            self.notice = notice
            state = .closed
            return []
        case (.failed(let token, let notice), .editing(let editing, .reloading(let current))) where current == token,
             (.failed(let token, let notice), .editing(let editing, .saving(let current, _))) where current == token:
            self.notice = notice
            state = .editing(editing, nil)
            return []
        case (.stopped(let token), .opening(let current, _)) where current == token:
            state = .closed
            return []
        case (.stopped(let token), .editing(let editing, .reloading(let current))) where current == token,
             (.stopped(let token), .editing(let editing, .saving(let current, _))) where current == token:
            state = .editing(editing, nil)
            return []
        case (.read, _), (.saved, _), (.failed, _), (.stopped, _):
            return []

        case (.listFailed(let notice), _):
            self.notice = notice
            return []
        case (.noticeDismissed, _):
            notice = nil
            return []
        case (.closed, .editing):
            notice = nil
            state = .closed
            return []
        // Another file is already on its way.
        case (.closed, .closed), (.closed, .opening):
            return []
        case (.accessEnded, _):
            notice = nil
            state = .closed
            return []

        case (.reloadAsked, .closed), (.reloadAsked, .opening), (.reloadAsked, .editing),
             (.saveAsked, .closed), (.saveAsked, .opening), (.saveAsked, .editing),
             (.edited, .closed), (.edited, .opening):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []
        }
    }

    private mutating func nextToken() -> Token {
        lastToken += 1
        return lastToken
    }
}
