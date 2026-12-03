import Foundation
import Observation

/// The workspace page's one access switch (None, Ask, Full). A new choice
/// waits for the person to confirm it, then shows at once while it saves and
/// falls back to the saved choice if the Mac refuses it. A second choice made
/// while one is saving is ignored, so the switch never runs ahead of the Mac.
@MainActor
@Observable
final class AidenWorkspaceAccessModel {
    /// The permission the Mac last confirmed.
    private(set) var saved: AidenWorkspacePermission
    /// A choice that is saving now, shown in place of `saved` until it lands.
    private(set) var saving: AidenWorkspacePermission?
    /// A choice waiting for the confirmation dialog.
    private(set) var pending: AidenWorkspacePermission?

    /// The switch's order: from no access to full access.
    static let options: [AidenWorkspacePermission] = [.none, .ask, .full]

    init(saved: AidenWorkspacePermission) {
        self.saved = saved
    }

    /// What the switch shows.
    var displayed: AidenWorkspacePermission { saving ?? saved }
    var isSaving: Bool { saving != nil }

    /// The person picked `permission`: it waits for confirmation, unless it is
    /// already the shown choice or another choice is still saving.
    func request(_ permission: AidenWorkspacePermission) {
        guard saving == nil, permission != displayed else { return }
        pending = permission
    }

    func cancel() {
        pending = nil
    }

    /// The Mac's own record moved to `permission`: another device, or the Mac,
    /// changed access while this page was open. A choice that is saving keeps
    /// the switch until it lands, and a confirmation that would now change
    /// nothing closes.
    func adopt(_ permission: AidenWorkspacePermission) {
        guard saving == nil else { return }
        saved = permission
        if pending == permission { pending = nil }
    }

    /// Saves `choice`, the one the confirmation dialog presented, through
    /// `update`, which answers whether the Mac took it. The dialog passes its
    /// choice in because it closes (and clears `pending`) before its button's
    /// action runs. Returns that answer, or nil when nothing was saved: the
    /// choice is already saved, or another one is still saving.
    @discardableResult
    func confirm(
        _ choice: AidenWorkspacePermission,
        update: (AidenWorkspacePermission) async -> Bool
    ) async -> Bool? {
        pending = nil
        guard saving == nil, choice != saved else { return nil }
        let target = choice
        saving = target
        let accepted = await update(target)
        saving = nil
        if accepted { saved = target }
        return accepted
    }
}

extension AidenWorkspacePermission {
    /// The switch's one-word label.
    var shortTitle: String {
        switch self {
        case .full: String(localized: "Full")
        case .ask: String(localized: "Ask")
        case .none: String(localized: "None")
        }
    }
}

/// Which of a workspace's chats are doing something, from the Inbox's chat
/// summaries. A chat the summaries don't list, or list as idle, is left out,
/// so a missing entry reads as idle.
enum AidenWorkspaceChatRowStates {
    static func states(summaries: [AidenChatSummary], workspaceId: String) -> [String: AidenChatRowState] {
        var states: [String: AidenChatRowState] = [:]
        for summary in summaries where summary.workspaceId == workspaceId {
            let state = summary.displayRowState
            if state != .idle { states[summary.id] = state }
        }
        return states
    }

    /// The row's trailing mark for `state`.
    static func mark(for state: AidenChatRowState?) -> Mark {
        switch state {
        case .working: .working
        case .needsApproval, .needsInput: .needsYou
        case .idle, nil: .time
        }
    }

    enum Mark: Equatable {
        /// The kit's working spinner (`AidenListRowMark.working`).
        case working
        /// The soft "Needs you" chip.
        case needsYou
        /// The short time since the chat last changed.
        case time
    }
}
