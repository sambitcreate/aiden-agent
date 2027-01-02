import Foundation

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

    /// What a row says under the chat's name; nothing when the chat is idle.
    static func status(for state: AidenChatRowState?) -> AidenRowStatus? {
        switch state {
        case .working: AidenRowStatus(String(localized: "Working"), tone: .working)
        case .needsApproval: AidenRowStatus(String(localized: "Needs approval"), tone: .warning)
        case .needsInput: AidenRowStatus(String(localized: "Has a question"), tone: .warning)
        case .idle, nil: nil
        }
    }
}
