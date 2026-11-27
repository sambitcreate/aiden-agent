import Foundation

/// Which half of the Workspaces list is showing: the ones in use, or the ones
/// archived on this device.
enum AidenWorkspacesListScope: String, CaseIterable, Identifiable, Sendable {
    case active
    case archived

    var id: String { rawValue }

    var title: String {
        switch self {
        case .active: String(localized: "Active")
        case .archived: String(localized: "Archived")
        }
    }
}

/// The line under a workspace's name: its branch and how many files it has
/// changed, so the list answers "where was I" without opening anything.
enum AidenWorkspaceRowDetail {
    /// "main · 3 changes", "feature/checkout" when nothing is changed, or the
    /// fallback (the workspace's permission) when it isn't a repository.
    static func text(branch: String?, uncommitted: Int?, fallback: String) -> String {
        let trimmed = branch?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        guard !trimmed.isEmpty else { return fallback }
        guard let uncommitted, uncommitted > 0 else { return trimmed }
        return "\(trimmed) · \(changes(uncommitted))"
    }

    static func text(for workspace: AidenWorkspace) -> String {
        text(
            branch: workspace.branchName ?? workspace.git?.branch,
            uncommitted: workspace.git?.uncommitted,
            fallback: workspace.permission.title
        )
    }

    static func changes(_ count: Int) -> String {
        count == 1 ? String(localized: "1 change") : String(localized: "\(count) changes")
    }
}

/// What the Workspaces list shows in place of rows.
enum AidenWorkspacesListPlaceholder: Equatable, Sendable {
    /// Rows are on screen; nothing stands in for them.
    case none
    /// The first list is still on its way: skeleton rows hold the space.
    case loading
    /// The scope has nothing in it.
    case empty(AidenWorkspacesListScope)

    static func resolve(
        scope: AidenWorkspacesListScope,
        connectionState: AidenRemoteConnectionState,
        hasLoadedWorkspaces: Bool,
        rowCount: Int
    ) -> AidenWorkspacesListPlaceholder {
        if rowCount > 0 { return .none }
        // Archive state is on this device, so only the active half waits on
        // the computer.
        if scope == .active, connectionState == .connecting, !hasLoadedWorkspaces { return .loading }
        return .empty(scope)
    }
}
