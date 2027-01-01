import Foundation

/// Pure state machine for `AidenNativeAppControlPanel` (`chat-app-control-panel`).
/// Fences load and apply requests by monotonically increasing tokens and clears
/// stale snapshot/confirmation/retry state whenever availability drops.
struct AidenAppControlPanelMachine: Equatable, Sendable {
    typealias Token = UInt64

    enum State: Equatable, Sendable {
        case unavailable(message: String, lastSnapshot: AidenAppControlSnapshot?)
        case loading(token: Token, lastSnapshot: AidenAppControlSnapshot?, status: String, retryOperation: AidenAppControlOperation?)
        case ready(snapshot: AidenAppControlSnapshot, status: String)
        case confirming(snapshot: AidenAppControlSnapshot, operation: AidenAppControlOperation, status: String, retryOperation: AidenAppControlOperation?)
        case applying(snapshot: AidenAppControlSnapshot?, operation: AidenAppControlOperation, token: Token)
        case unconfirmed(snapshot: AidenAppControlSnapshot?, operation: AidenAppControlOperation, status: String)
    }

    enum Event: Equatable, Sendable {
        case availabilityChanged(Bool, cachedSnapshot: AidenAppControlSnapshot? = nil)
        case refreshRequested
        case loaded(token: Token, AidenAppControlSnapshot)
        case loadFailed(token: Token, message: String)
        case loadCancelled(token: Token)
        case proposed(AidenAppControlOperation)
        case confirmationDismissed
        case applyConfirmed
        case checkChangeRequested
        case applied(token: Token, AidenAppControlReceipt)
        case applyFailed(token: Token, message: String)
        case applyCancelled(token: Token)
        case disappeared
    }

    enum Effect: Equatable, Sendable {
        case load(Token)
        case apply(AidenAppControlOperation, Token)
        case clearCache
    }

    private(set) var state: State = .unavailable(message: "", lastSnapshot: nil)
    private var lastToken: Token = 0

    var snapshot: AidenAppControlSnapshot? {
        switch state {
        case .unavailable(_, let last): last
        case .loading(_, let last, _, _): last
        case .ready(let snapshot, _): snapshot
        case .confirming(let snapshot, _, _, _): snapshot
        case .applying(let snapshot, _, _): snapshot
        case .unconfirmed(let snapshot, _, _): snapshot
        }
    }

    var isPending: Bool {
        if case .applying = state { return true }
        return false
    }

    var canInteract: Bool {
        switch state {
        case .ready, .unconfirmed: true
        case .unavailable, .loading, .confirming, .applying: false
        }
    }

    var status: String {
        switch state {
        case .unavailable(let message, _): message
        case .loading(_, _, let status, _): status
        case .ready(_, let status): status
        case .confirming(_, _, let status, _): status
        case .applying: ""
        case .unconfirmed(_, _, let status): status
        }
    }

    var confirmation: AidenAppControlOperation? {
        if case .confirming(_, let operation, _, _) = state { return operation }
        return nil
    }

    var retryOperation: AidenAppControlOperation? {
        switch state {
        case .loading(_, _, _, let retry): retry
        case .confirming(_, _, _, let retry): retry
        case .applying(_, let operation, _): operation
        case .unconfirmed(_, let operation, _): operation
        case .unavailable, .ready: nil
        }
    }

    private mutating func nextToken() -> Token {
        lastToken += 1
        return lastToken
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (state, event) {
        case (_, .availabilityChanged(false, _)):
            state = .unavailable(message: "", lastSnapshot: nil)
            return [.clearCache]

        case (.unavailable, .availabilityChanged(true, let cached)),
             (.loading, .availabilityChanged(true, let cached)),
             (.ready, .availabilityChanged(true, let cached)),
             (.confirming, .availabilityChanged(true, let cached)),
             (.applying, .availabilityChanged(true, let cached)),
             (.unconfirmed, .availabilityChanged(true, let cached)):
            let token = nextToken()
            state = .loading(token: token, lastSnapshot: cached, status: "", retryOperation: nil)
            return [.load(token)]

        case (.unavailable, .disappeared),
             (.loading, .disappeared),
             (.ready, .disappeared),
             (.confirming, .disappeared),
             (.applying, .disappeared),
             (.unconfirmed, .disappeared):
            state = .unavailable(message: "", lastSnapshot: nil)
            return [.clearCache]

        case (.ready(let snapshot, let status), .refreshRequested):
            let token = nextToken()
            state = .loading(token: token, lastSnapshot: snapshot, status: status, retryOperation: nil)
            return [.load(token)]

        case (.unconfirmed(let snapshot, let operation, let status), .refreshRequested):
            let token = nextToken()
            state = .loading(token: token, lastSnapshot: snapshot, status: status, retryOperation: operation)
            return [.load(token)]

        case (.unavailable(_, let last), .refreshRequested):
            let token = nextToken()
            state = .loading(token: token, lastSnapshot: last, status: "", retryOperation: nil)
            return [.load(token)]

        case (.loading(_, let last, let status, let retry), .refreshRequested):
            let token = nextToken()
            state = .loading(token: token, lastSnapshot: last, status: status, retryOperation: retry)
            return [.load(token)]

        case (.confirming, .refreshRequested), (.applying, .refreshRequested):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []

        case (.loading(let current, _, let status, let retry), .loaded(let token, let loaded)):
            guard current == token else { return [] }
            if let retry {
                state = .unconfirmed(snapshot: loaded, operation: retry, status: status)
            } else {
                state = .ready(snapshot: loaded, status: status)
            }
            return []

        case (.unavailable, .loaded), (.ready, .loaded), (.confirming, .loaded),
             (.applying, .loaded), (.unconfirmed, .loaded):
            return []

        case (.loading(let current, _, _, let retry), .loadFailed(let token, let message)):
            guard current == token else { return [] }
            if let retry {
                state = .unconfirmed(snapshot: nil, operation: retry, status: message)
            } else {
                state = .unavailable(message: message, lastSnapshot: nil)
            }
            return []

        case (.unavailable, .loadFailed), (.ready, .loadFailed), (.confirming, .loadFailed),
             (.applying, .loadFailed), (.unconfirmed, .loadFailed):
            return []

        case (.loading(let current, let last, let status, let retry), .loadCancelled(let token)):
            guard current == token else { return [] }
            if let retry {
                state = .unconfirmed(snapshot: last, operation: retry, status: status)
            } else if let last {
                state = .ready(snapshot: last, status: status)
            } else {
                state = .unavailable(message: status, lastSnapshot: nil)
            }
            return []

        case (.unavailable, .loadCancelled), (.ready, .loadCancelled), (.confirming, .loadCancelled),
             (.applying, .loadCancelled), (.unconfirmed, .loadCancelled):
            return []

        case (.ready(let snapshot, let status), .proposed(let operation)):
            state = .confirming(snapshot: snapshot, operation: operation, status: status, retryOperation: nil)
            return []

        case (.unconfirmed(let snapshot?, let retry, let status), .proposed(let operation)):
            state = .confirming(snapshot: snapshot, operation: operation, status: status, retryOperation: retry)
            return []

        case (.unavailable, .proposed), (.loading, .proposed), (.confirming, .proposed),
             (.applying, .proposed), (.unconfirmed(nil, _, _), .proposed):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []

        case (.confirming(let snapshot, _, let status, let retry), .confirmationDismissed):
            if let retry {
                state = .unconfirmed(snapshot: snapshot, operation: retry, status: status)
            } else {
                state = .ready(snapshot: snapshot, status: status)
            }
            return []

        case (.unavailable, .confirmationDismissed), (.loading, .confirmationDismissed),
             (.ready, .confirmationDismissed), (.applying, .confirmationDismissed),
             (.unconfirmed, .confirmationDismissed):
            return []

        case (.confirming(let snapshot, let operation, _, _), .applyConfirmed):
            let token = nextToken()
            state = .applying(snapshot: snapshot, operation: operation, token: token)
            return [.apply(operation, token)]

        case (.unavailable, .applyConfirmed), (.loading, .applyConfirmed), (.ready, .applyConfirmed),
             (.applying, .applyConfirmed), (.unconfirmed, .applyConfirmed):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []

        case (.unconfirmed(let snapshot, let operation, _), .checkChangeRequested):
            let token = nextToken()
            state = .applying(snapshot: snapshot, operation: operation, token: token)
            return [.apply(operation, token)]

        case (.unavailable, .checkChangeRequested), (.loading, .checkChangeRequested),
             (.ready, .checkChangeRequested), (.confirming, .checkChangeRequested),
             (.applying, .checkChangeRequested):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []

        case (.applying(let snapshot, let operation, let current), .applied(let token, let receipt)):
            guard current == token else { return [] }
            let loadToken = nextToken()
            if receipt.status == "outcome_unknown" {
                let message = "The change could not be confirmed. Refresh its current value; checking the change will not repeat it."
                state = .loading(token: loadToken, lastSnapshot: snapshot, status: message, retryOperation: operation)
            } else {
                let message = receipt.warning ?? (receipt.effective == "now" ? "Saved." : "Saved. Applies to subsequent agent work.")
                state = .loading(token: loadToken, lastSnapshot: snapshot, status: message, retryOperation: nil)
            }
            return [.load(loadToken)]

        case (.unavailable, .applied), (.loading, .applied), (.ready, .applied),
             (.confirming, .applied), (.unconfirmed, .applied):
            return []

        case (.applying(_, let operation, let current), .applyFailed(let token, let message)):
            guard current == token else { return [] }
            state = .unconfirmed(snapshot: nil, operation: operation, status: message)
            return []

        case (.unavailable, .applyFailed), (.loading, .applyFailed), (.ready, .applyFailed),
             (.confirming, .applyFailed), (.unconfirmed, .applyFailed):
            return []

        case (.applying(let snapshot, let operation, let current), .applyCancelled(let token)):
            guard current == token else { return [] }
            state = .unconfirmed(
                snapshot: snapshot,
                operation: operation,
                status: "The change could not be confirmed. Check the change after reconnecting."
            )
            return []

        case (.unavailable, .applyCancelled), (.loading, .applyCancelled), (.ready, .applyCancelled),
             (.confirming, .applyCancelled), (.unconfirmed, .applyCancelled):
            return []
        }
    }
}

/// Pure state machine for `AidenAppProposalCard` (`chat-app-proposal-card`).
/// Draft secret values live ONLY inside `.pending`, so submitting, settling,
/// going unavailable, or disappearing drops every secret automatically.
struct AidenAppProposalCardMachine: Equatable, Sendable {
    typealias Token = UInt64

    enum State: Equatable, Sendable {
        case unavailable
        case loading(token: Token, lastView: AidenAppProposalView?)
        case pending(view: AidenAppProposalView, selectedScopeId: String?, secretValues: [String: String], errorMessage: String)
        case submitting(view: AidenAppProposalView, selectedScopeId: String?, token: Token)
        case settled(view: AidenAppProposalView)
        case failed(message: String, lastView: AidenAppProposalView?)
    }

    enum Event: Equatable, Sendable {
        case availabilityChanged(Bool, cachedView: AidenAppProposalView? = nil)
        case loaded(token: Token, AidenAppProposalView)
        case loadFailed(token: Token, message: String)
        case loadCancelled(token: Token)
        case externalViewChanged(AidenAppProposalView)
        case scopeSelected(String)
        case secretChanged(key: String, value: String)
        case submitRequested(decision: String, canRespond: Bool)
        case submitted(token: Token, AidenAppProposalView)
        case submitFailed(token: Token, message: String)
        case submitCancelled(token: Token)
        case disappeared
    }

    enum Effect: Equatable, Sendable {
        case load(Token)
        case submit(AidenAppProposalDecision, Token)
        case clearCache
    }

    private(set) var state: State = .unavailable
    private var lastToken: Token = 0

    var view: AidenAppProposalView? {
        switch state {
        case .unavailable: nil
        case .loading(_, let lastView): lastView
        case .pending(let view, _, _, _): view
        case .submitting(let view, _, _): view
        case .settled(let view): view
        case .failed(_, let lastView): lastView
        }
    }

    var isBusy: Bool {
        if case .submitting = state { return true }
        return false
    }

    var canInteract: Bool {
        if case .pending = state { return true }
        return false
    }

    var errorMessage: String {
        switch state {
        case .pending(_, _, _, let message): message
        case .failed(let message, _): message
        case .unavailable, .loading, .submitting, .settled: ""
        }
    }

    var selectedScopeId: String? {
        switch state {
        case .pending(_, let id, _, _): id
        case .submitting(_, let id, _): id
        case .unavailable, .loading, .settled, .failed: nil
        }
    }

    var secretValues: [String: String] {
        if case .pending(_, _, let secrets, _) = state { return secrets }
        return [:]
    }

    static func activeScope(for view: AidenAppProposalView, selectedScopeId: String?) -> AidenAppProposalScopeOption? {
        guard let options = view.scopeOptions, !options.isEmpty else { return nil }
        if let selectedScopeId, let match = options.first(where: { $0.id == selectedScopeId }) {
            return match
        }
        if let defaultId = view.defaultScopeId, let match = options.first(where: { $0.id == defaultId }) {
            return match
        }
        return options.first
    }

    private mutating func nextToken() -> Token {
        lastToken += 1
        return lastToken
    }

    private mutating func adopt(_ view: AidenAppProposalView, preservingScope scope: String? = nil) {
        if view.status == "pending" {
            state = .pending(view: view, selectedScopeId: scope, secretValues: [:], errorMessage: "")
        } else {
            state = .settled(view: view)
        }
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (state, event) {
        case (_, .availabilityChanged(false, _)):
            state = .unavailable
            return [.clearCache]

        case (_, .disappeared):
            state = .unavailable
            return [.clearCache]

        case (.unavailable, .availabilityChanged(true, let cached)),
             (.loading, .availabilityChanged(true, let cached)),
             (.pending, .availabilityChanged(true, let cached)),
             (.submitting, .availabilityChanged(true, let cached)),
             (.settled, .availabilityChanged(true, let cached)),
             (.failed, .availabilityChanged(true, let cached)):
            let token = nextToken()
            state = .loading(token: token, lastView: cached)
            return [.load(token)]

        case (.loading(let current, _), .loaded(let token, let loaded)):
            guard current == token else { return [] }
            adopt(loaded)
            return []

        case (.unavailable, .loaded), (.pending, .loaded), (.submitting, .loaded),
             (.settled, .loaded), (.failed, .loaded):
            return []

        case (.loading(let current, let cached), .loadFailed(let token, let message)):
            guard current == token else { return [] }
            state = .failed(message: message, lastView: cached)
            return []

        case (.unavailable, .loadFailed), (.pending, .loadFailed), (.submitting, .loadFailed),
             (.settled, .loadFailed), (.failed, .loadFailed):
            return []

        case (.loading(let current, let cached), .loadCancelled(let token)):
            guard current == token else { return [] }
            if let cached {
                adopt(cached)
            } else {
                state = .unavailable
            }
            return []

        case (.unavailable, .loadCancelled), (.pending, .loadCancelled), (.submitting, .loadCancelled),
             (.settled, .loadCancelled), (.failed, .loadCancelled):
            return []

        case (.pending(let current, let scope, let secrets, let error), .externalViewChanged(let updated)):
            if updated.status != "pending" {
                state = .settled(view: updated)
            } else if updated != current {
                state = .pending(view: updated, selectedScopeId: scope, secretValues: secrets, errorMessage: error)
            }
            return []

        case (.unavailable, .externalViewChanged(let updated)),
             (.loading, .externalViewChanged(let updated)),
             (.settled, .externalViewChanged(let updated)),
             (.failed, .externalViewChanged(let updated)):
            adopt(updated)
            return []

        case (.submitting, .externalViewChanged(let updated)):
            if updated.status != "pending" {
                state = .settled(view: updated)
            }
            return []

        case (.pending(let view, _, let secrets, let error), .scopeSelected(let id)):
            state = .pending(view: view, selectedScopeId: id, secretValues: secrets, errorMessage: error)
            return []

        case (.unavailable, .scopeSelected), (.loading, .scopeSelected), (.submitting, .scopeSelected),
             (.settled, .scopeSelected), (.failed, .scopeSelected):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []

        case (.pending(let view, let scope, var secrets, let error), .secretChanged(let key, let value)):
            secrets[key] = value
            state = .pending(view: view, selectedScopeId: scope, secretValues: secrets, errorMessage: error)
            return []

        case (.unavailable, .secretChanged), (.loading, .secretChanged), (.submitting, .secretChanged),
             (.settled, .secretChanged), (.failed, .secretChanged):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []

        case (.pending(let view, let scope, let secrets, _), .submitRequested(let decision, let canRespond)):
            guard canRespond else {
                AidenMachineTrace.refused(event, in: state, by: Self.self)
                return []
            }
            let active = Self.activeScope(for: view, selectedScopeId: scope)
            let submittedSecrets: [String: String]? = decision == "approve"
                ? secrets.filter { !$0.value.isEmpty }
                : nil
            let payload = AidenAppProposalDecision(
                decision: decision,
                digest: active?.digest ?? view.digest,
                scopeId: active?.id,
                secrets: (submittedSecrets?.isEmpty == false) ? submittedSecrets : nil
            )
            let token = nextToken()
            // Transitioning to `.submitting` drops draft secrets immediately.
            state = .submitting(view: view, selectedScopeId: scope, token: token)
            return [.submit(payload, token)]

        case (.unavailable, .submitRequested), (.loading, .submitRequested), (.submitting, .submitRequested),
             (.settled, .submitRequested), (.failed, .submitRequested):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []

        case (.submitting(_, let scope, let current), .submitted(let token, let updated)):
            guard current == token else { return [] }
            adopt(updated, preservingScope: scope)
            return []

        case (.unavailable, .submitted), (.loading, .submitted), (.pending, .submitted),
             (.settled, .submitted), (.failed, .submitted):
            return []

        case (.submitting(let view, let scope, let current), .submitFailed(let token, let message)):
            guard current == token else { return [] }
            state = .pending(view: view, selectedScopeId: scope, secretValues: [:], errorMessage: message)
            return []

        case (.unavailable, .submitFailed), (.loading, .submitFailed), (.pending, .submitFailed),
             (.settled, .submitFailed), (.failed, .submitFailed):
            return []

        case (.submitting(let view, let scope, let current), .submitCancelled(let token)):
            guard current == token else { return [] }
            state = .pending(view: view, selectedScopeId: scope, secretValues: [:], errorMessage: "")
            return []

        case (.unavailable, .submitCancelled), (.loading, .submitCancelled), (.pending, .submitCancelled),
             (.settled, .submitCancelled), (.failed, .submitCancelled):
            return []
        }
    }
}
