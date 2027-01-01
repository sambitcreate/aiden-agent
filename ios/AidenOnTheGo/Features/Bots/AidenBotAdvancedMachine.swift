import Foundation

/// A Bot's model and access while the person edits them: the Bot and the
/// catalog they started from, and their draft on top.
struct AidenBotAdvancedMachine: Equatable, Sendable {
    typealias Token = UInt64
    typealias Pairing = AidenBotSessionIdentity.Pairing

    struct Editing: Equatable, Sendable {
        var bot: AidenBotDetail
        var catalog: AidenBotCapabilityCatalog
        var draft: AidenBotEditorDraft
        let context: AidenRemoteRequestContext

        var isDirty: Bool {
            aidenBotEditorIsDirty(draft: draft, cleanCreateDraft: nil, baselineBot: bot, catalog: catalog, isCreating: false)
        }

        /// The same edits on top of what the Mac holds now.
        func rebased(on bot: AidenBotDetail, catalog: AidenBotCapabilityCatalog, context: AidenRemoteRequestContext) throws -> Editing {
            let draft = isDirty
                ? try aidenBotEditorRebasedDraft(
                    draft, baseline: self.bot, baselineCatalog: self.catalog,
                    authoritative: bot, authoritativeCatalog: catalog
                )
                : try aidenBotEditorResolvedDraft(mode: .edit(botID: bot.id), catalog: catalog, bot: bot)
            return Editing(bot: bot, catalog: catalog, draft: draft, context: context)
        }
    }

    enum State: Equatable, Sendable {
        /// Nothing to edit yet. Nil once its read was called off.
        case cold(Token?)
        /// Editable whether or not it is being read again.
        case editing(Editing, reading: Token?)
        case failed(String)
    }

    enum Event: Equatable, Sendable {
        /// The page's task began, which it also does each time a page pushed
        /// over this one closes.
        case started(Pairing)
        /// Connected again, or Try Again.
        case askedAgain
        case savedCopy(Token, AidenBotDetail, AidenBotCapabilityCatalog, AidenRemoteRequestContext)
        case loaded(Token, AidenBotDetail, AidenBotCapabilityCatalog, AidenRemoteRequestContext)
        case failed(Token, String)
        case stopped(Token)
        case edited(AidenBotEditorDraft)
        /// Another control on the page saved the Bot.
        case botSaved(AidenBotDetail)
    }

    enum Effect: Equatable, Sendable {
        /// Another pairing: what the page keeps beside this goes too.
        case startOver
        case read(Token)
    }

    private(set) var state: State = .cold(nil)
    private(set) var pairing: Pairing?
    private var lastToken: Token = 0

    var editing: Editing? {
        if case .editing(let editing, _) = state { return editing }
        return nil
    }

    var failure: String? {
        if case .failed(let message) = state { return message }
        return nil
    }

    var isCold: Bool {
        if case .cold = state { return true }
        return false
    }

    func isCurrent(_ token: Token) -> Bool {
        switch state {
        case .cold(token), .editing(_, reading: token): true
        case .cold, .editing, .failed: false
        }
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (event, state) {
        // A page over this one closed: what was changed here is still unsaved.
        case (.started(let next), _) where next == pairing:
            return [read()]
        case (.started(let next), _):
            pairing = next
            state = .cold(nil)
            return [.startOver, read()]

        case (.askedAgain, _):
            return [read()]

        case (.savedCopy(let token, let bot, let catalog, let context), .cold(let current)) where current == token:
            guard let draft = AidenBotEditorDraft(detail: bot, catalog: catalog) else { return [] }
            state = .editing(Editing(bot: bot, catalog: catalog, draft: draft, context: context), reading: token)
            return []
        // The Mac answered first, or this one was overtaken.
        case (.savedCopy, _):
            return []

        case (.loaded(let token, let bot, let catalog, let context), .cold(let current)) where current == token:
            do {
                let draft = try aidenBotEditorResolvedDraft(mode: .edit(botID: bot.id), catalog: catalog, bot: bot)
                state = .editing(Editing(bot: bot, catalog: catalog, draft: draft, context: context), reading: nil)
            } catch {
                state = .failed(aidenBotFriendlyLoadError(error))
            }
            return []
        case (.loaded(let token, let bot, let catalog, let context), .editing(let editing, reading: let current)) where current == token:
            // Edits the Mac's new catalog can't take stay as they were made.
            let next = try? editing.rebased(on: bot, catalog: catalog, context: context)
            state = .editing(next ?? editing, reading: nil)
            return []

        case (.failed(let token, let message), .cold(let current)) where current == token:
            state = .failed(message)
            return []
        // Saved settings stay editable with no Mac.
        case (.failed(let token, _), .editing(let editing, reading: let current)) where current == token,
             (.stopped(let token), .editing(let editing, reading: let current)) where current == token:
            state = .editing(editing, reading: nil)
            return []
        case (.stopped(let token), .cold(let current)) where current == token:
            state = .cold(nil)
            return []

        case (.loaded, _), (.failed, _), (.stopped, _):
            return []

        case (.edited(let draft), .editing(var editing, let reading)):
            editing.draft = draft
            state = .editing(editing, reading: reading)
            return []
        case (.botSaved(let bot), .editing(var editing, let reading)):
            if let next = try? editing.rebased(on: bot, catalog: editing.catalog, context: editing.context) {
                editing = next
            } else {
                editing.bot = bot
            }
            state = .editing(editing, reading: reading)
            return []
        case (.edited, .cold), (.edited, .failed), (.botSaved, .cold), (.botSaved, .failed):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []
        }
    }

    private mutating func read() -> Effect {
        lastToken += 1
        switch state {
        case .cold, .failed: state = .cold(lastToken)
        case .editing(let editing, _): state = .editing(editing, reading: lastToken)
        }
        return .read(lastToken)
    }
}
