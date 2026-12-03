import SwiftUI

enum AidenNewAgentChoice: String, CaseIterable, Identifiable {
    case noWorkspace
    case existingWorkspace
    case newWorkspace
    case scratchWorkspace

    var id: String { rawValue }

    /// The choices to offer: No Workspace only when the Mac lists a Chats home (revision 51).
    static func available(noWorkspace: Bool) -> [AidenNewAgentChoice] {
        allCases.filter { noWorkspace || $0 != .noWorkspace }
    }

    var title: String {
        switch self {
        case .noWorkspace: "No Workspace"
        case .existingWorkspace: "Existing Workspace"
        case .newWorkspace: "New Workspace"
        case .scratchWorkspace: "Managed Scratch Workspace"
        }
    }

    var detail: String {
        switch self {
        case .noWorkspace: "Use your global settings. Aiden keeps a private folder for this chat."
        case .existingWorkspace: "Start another chat without creating a folder."
        case .newWorkspace: "Create a reusable workspace for ongoing work."
        case .scratchWorkspace: "Use an isolated workspace Aiden can clean up later."
        }
    }

    var symbol: String {
        switch self {
        case .noWorkspace: "bubble.left.and.bubble.right"
        case .existingWorkspace: "folder"
        case .newWorkspace: "folder.badge.plus"
        case .scratchWorkspace: "hammer.fill"
        }
    }
}
