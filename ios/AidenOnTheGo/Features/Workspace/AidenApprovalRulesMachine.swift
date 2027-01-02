import Foundation

/// The rules page: what the computer last confirmed, the changes it hasn't
/// answered on top, and the read that settles them after one is refused.
struct AidenApprovalRulesMachine: Equatable, Sendable {
    typealias Token = Int

    enum Edit: AidenPendingEdit {
        case move(AidenOpaqueJSON, AidenApprovalRuleGroup)
        case remove(AidenOpaqueJSON)
        /// Shows only in the computer's answer, which names the new row.
        case add

        func applied(to page: AidenApprovalRulesView) -> AidenApprovalRulesView {
            var page = page
            switch self {
            case .move(let ref, let group):
                if let index = page.rows.firstIndex(where: { $0.ref == ref }) { page.rows[index].group = group }
            case .remove(let ref):
                page.rows.removeAll { $0.ref == ref }
            case .add:
                break
            }
            return page
        }

        var ref: AidenOpaqueJSON? {
            switch self {
            case .move(let ref, _), .remove(let ref): ref
            case .add: nil
            }
        }
    }

    enum Read: Equatable, Sendable {
        case idle
        /// Wanted once the last change has been answered.
        case owed
        case out(Token, AidenPendingEdits<Edit>.ReadMark)
    }

    struct State: Equatable, Sendable {
        var page = AidenPendingEdits<Edit>()
        var read = Read.idle
    }

    enum Event: Equatable, Sendable {
        case load
        case loaded(Token, AidenApprovalRulesView)
        case loadFailed(Token)
        case change(Edit)
        case answered(AidenPendingEdits<Edit>.ID, AidenApprovalRulesView)
        /// The computer no longer has the rule.
        case gone(AidenPendingEdits<Edit>.ID)
        case refused(AidenPendingEdits<Edit>.ID)
        case cancelled(AidenPendingEdits<Edit>.ID)
    }

    enum Effect: Equatable, Sendable {
        case read(Token)
        case send(AidenPendingEdits<Edit>.ID, Edit)
    }

    private(set) var state = State()
    private var lastToken: Token = 0

    var shown: AidenApprovalRulesView? { state.page.shown }

    func isReading(_ token: Token) -> Bool {
        if case .out(token, _) = state.read { return true }
        return false
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch event {
        case .load:
            return [read()]
        case .loaded(let token, let page):
            guard case .out(token, let mark) = state.read else { return [] }
            state.read = .idle
            state.page.adopt(page, readAt: mark)
            return []
        case .loadFailed(let token):
            guard case .out(token, _) = state.read else { return [] }
            state.read = .idle
            return []
        case .change(let edit):
            guard canTake(edit) else {
                AidenMachineTrace.refused(event, in: state.read, by: Self.self)
                return []
            }
            return [.send(state.page.enqueue(edit), edit)]
        case .answered(let id, let page):
            guard isPending(id) else { return [] }
            // Not the newest answer, so the page may miss this change.
            if !state.page.succeed(id, with: page) { state.read = .owed }
            return settle()
        case .gone(let id):
            guard let edit = state.page.pending.first(where: { $0.id == id })?.edit,
                  let confirmed = state.page.confirmed, let ref = edit.ref else { return [] }
            state.page.succeed(id, with: Edit.remove(ref).applied(to: confirmed))
            // Removing it is done. Moving it isn't, so the page is checked.
            if case .move = edit { state.read = .owed }
            return settle()
        case .refused(let id):
            guard state.page.fail(id) else { return [] }
            state.read = .owed
            return settle()
        case .cancelled(let id):
            state.page.fail(id)
            return settle()
        }
    }

    private func isPending(_ id: AidenPendingEdits<Edit>.ID) -> Bool {
        state.page.pending.contains { $0.id == id }
    }

    /// One change at a time for a rule, and none while the computer can't read
    /// its rules. The first rule can be added before the page has loaded.
    private func canTake(_ edit: Edit) -> Bool {
        if case .add = edit {
            return shown?.unreadable != true && !state.page.pending.contains { $0.edit == .add }
        }
        guard let shown, !shown.unreadable else { return false }
        return !state.page.pending.contains { $0.edit.ref == edit.ref } && shown.rows.contains { $0.ref == edit.ref }
    }

    private mutating func settle() -> [Effect] {
        guard state.page.pending.isEmpty, state.read == .owed else { return [] }
        return [read()]
    }

    private mutating func read() -> Effect {
        lastToken += 1
        state.read = .out(lastToken, state.page.readMark)
        return .read(lastToken)
    }
}
