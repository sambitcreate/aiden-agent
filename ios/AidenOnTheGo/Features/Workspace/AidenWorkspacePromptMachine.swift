import Foundation

/// The one thing the Workspaces list is asking about a workspace, and a typed
/// name kept in case the Mac refuses it. An alert closes before its button's
/// action runs, so an answer names its workspace rather than relying on what is
/// still being asked.
struct AidenWorkspacePromptMachine: Equatable, Sendable {
    enum Question: Equatable, Sendable {
        case name
        case firstArchive
        case removal
    }

    enum State: Equatable, Sendable {
        case none
        case asking(Question, AidenWorkspace)
    }

    struct KeptName: Equatable, Sendable {
        let workspaceId: String
        let text: String
    }

    enum Event: Equatable, Sendable {
        case ask(Question, AidenWorkspace)
        case closed
        /// Sent, and kept until the Mac takes it.
        case sentName(String, workspaceId: String)
        case forgetName(workspaceId: String)
    }

    private(set) var state: State = .none
    private(set) var keptName: KeptName?

    var workspace: AidenWorkspace? {
        if case .asking(_, let workspace) = state { return workspace }
        return nil
    }

    func isAsking(_ question: Question) -> Bool {
        if case .asking(question, _) = state { return true }
        return false
    }

    /// What the name field starts with: the name that was refused, or the one
    /// the workspace has.
    func startingName(for workspace: AidenWorkspace) -> String {
        if let keptName, keptName.workspaceId == workspace.id { return keptName.text }
        return workspace.name
    }

    mutating func handle(_ event: Event) {
        switch event {
        case .ask(let question, let workspace):
            state = .asking(question, workspace)
        case .closed:
            state = .none
        case .sentName(let text, let id):
            keptName = KeptName(workspaceId: id, text: text)
        case .forgetName(let id):
            if keptName?.workspaceId == id { keptName = nil }
        }
    }
}
