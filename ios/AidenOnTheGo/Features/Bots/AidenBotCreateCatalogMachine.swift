import Foundation

/// The picked computer's models inside New Bot. Picking another computer
/// starts over: each has its own, so the last one's pick can't come along.
struct AidenBotCreateCatalogMachine: Equatable, Sendable {
    typealias Token = UInt64

    enum State: Equatable, Sendable {
        /// Nil once its read was called off.
        case loading(Token?)
        case ready(AidenBotCapabilityCatalog, AidenBotEditorDraft, reading: Token?)
        /// The computer makes a Bot with no model, and has none to offer.
        case needsModel(AidenBotCapabilityCatalog, reading: Token?)
        /// It has no model to offer, and a Bot there needs one.
        case unusable(AidenBotCapabilityCatalog, reading: Token?)
        case failed(String)
    }

    /// A computer's models with the one it would use, if it has one.
    struct Offer: Equatable, Sendable {
        let catalog: AidenBotCapabilityCatalog
        let recommended: AidenBotEditorDraft?
        let allowsNoModel: Bool
    }

    enum Event: Equatable, Sendable {
        /// The sheet's task began: a computer was picked, or a page pushed over
        /// the sheet closed.
        case started(AidenNewWorkTarget?)
        case askedAgain
        case connected
        case offered(Token, Offer, isSaved: Bool)
        case failed(Token, String)
        case stopped(Token)
        case picked(AidenBotEditorDraft)
    }

    enum Effect: Equatable, Sendable {
        case read(Token)
    }

    private(set) var target: AidenNewWorkTarget?
    private(set) var state: State
    /// What a Try Again brought back, until the computer's models can judge it.
    private var carried: AidenBotEditorDraft?
    private var lastToken: Token = 0

    init(target: AidenNewWorkTarget?, draft: AidenBotEditorDraft? = nil) {
        self.target = target
        carried = draft
        state = .loading(nil)
    }

    var catalog: AidenBotCapabilityCatalog? {
        switch state {
        case .ready(let catalog, _, _), .needsModel(let catalog, _), .unusable(let catalog, _): catalog
        case .loading, .failed: nil
        }
    }

    var draft: AidenBotEditorDraft? {
        if case .ready(_, let draft, _) = state { return draft }
        return carried
    }

    var failure: String? {
        if case .failed(let message) = state { return message }
        return nil
    }

    var needsModel: Bool {
        if case .needsModel = state { return true }
        return false
    }

    func isCurrent(_ token: Token) -> Bool {
        switch state {
        case .loading(token), .ready(_, _, reading: token), .needsModel(_, reading: token), .unusable(_, reading: token): true
        case .loading, .ready, .needsModel, .unusable, .failed: false
        }
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (event, state) {
        case (.started(let next), _):
            if next != target {
                target = next
                carried = nil
                state = .loading(nil)
            }
            return [read()]
        case (.askedAgain, _):
            return [read()]
        case (.connected, .loading), (.connected, .failed):
            return [read()]
        case (.connected, .ready), (.connected, .needsModel), (.connected, .unusable):
            return []

        case (.offered(let token, let offer, let isSaved), _) where isCurrent(token):
            // The computer's own answer is never replaced by a saved copy.
            if isSaved, catalog != nil { return [] }
            let reading = isSaved ? token : nil
            // A model already picked stays while the computer still offers it.
            if let draft, Self.isOffered(draft, by: offer.catalog) {
                state = .ready(offer.catalog, draft, reading: reading)
            } else if let recommended = offer.recommended {
                state = .ready(offer.catalog, recommended, reading: reading)
            } else if offer.allowsNoModel {
                state = .needsModel(offer.catalog, reading: reading)
            } else {
                state = .unusable(offer.catalog, reading: reading)
            }
            carried = nil
            return []

        case (.failed(let token, let message), .loading(let current)) where current == token:
            state = .failed(message)
            return []
        case (.stopped(let token), .loading(let current)) where current == token:
            state = .loading(nil)
            return []
        // What the computer said before still stands.
        case (.failed(let token, _), .ready(let catalog, let draft, reading: let current)) where current == token,
             (.stopped(let token), .ready(let catalog, let draft, reading: let current)) where current == token:
            state = .ready(catalog, draft, reading: nil)
            return []
        case (.failed(let token, _), .needsModel(let catalog, reading: let current)) where current == token,
             (.stopped(let token), .needsModel(let catalog, reading: let current)) where current == token:
            state = .needsModel(catalog, reading: nil)
            return []
        case (.failed(let token, _), .unusable(let catalog, reading: let current)) where current == token,
             (.stopped(let token), .unusable(let catalog, reading: let current)) where current == token:
            state = .unusable(catalog, reading: nil)
            return []
        case (.offered, _), (.failed, _), (.stopped, _):
            return []

        case (.picked(let draft), .ready(let catalog, _, let reading)):
            state = .ready(catalog, draft, reading: reading)
            return []
        case (.picked, .loading), (.picked, .needsModel), (.picked, .unusable), (.picked, .failed):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []
        }
    }

    /// The sheet keeps the name apart from the pick, so the pick alone isn't
    /// something that could be saved yet.
    private static func isOffered(_ draft: AidenBotEditorDraft, by catalog: AidenBotCapabilityCatalog) -> Bool {
        var named = draft
        if named.name.isEmpty { named.name = "Bot" }
        return named.isSaveable(catalog: catalog)
    }

    private mutating func read() -> Effect {
        lastToken += 1
        switch state {
        case .loading, .failed: state = .loading(lastToken)
        case .ready(let catalog, let draft, _): state = .ready(catalog, draft, reading: lastToken)
        case .needsModel(let catalog, _): state = .needsModel(catalog, reading: lastToken)
        case .unusable(let catalog, _): state = .unusable(catalog, reading: lastToken)
        }
        return .read(lastToken)
    }
}
