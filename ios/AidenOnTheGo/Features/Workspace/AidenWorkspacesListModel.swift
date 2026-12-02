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

    /// One machine the list draws from: whether it is still connecting and
    /// whether its first workspace list has arrived.
    struct HostLoad: Equatable, Sendable {
        let connectionState: AidenRemoteConnectionState
        let hasLoadedWorkspaces: Bool

        /// Connecting with nothing loaded yet, so an empty list says nothing.
        var isWaiting: Bool { connectionState == .connecting && !hasLoadedWorkspaces }
    }

    static func resolve(
        scope: AidenWorkspacesListScope,
        connectionState: AidenRemoteConnectionState,
        hasLoadedWorkspaces: Bool,
        rowCount: Int,
        hasArchivedWorkspaces: Bool = false
    ) -> AidenWorkspacesListPlaceholder {
        resolve(
            scope: scope,
            hosts: [HostLoad(connectionState: connectionState, hasLoadedWorkspaces: hasLoadedWorkspaces)],
            rowCount: rowCount,
            hasArchivedWorkspaces: hasArchivedWorkspaces
        )
    }

    /// With several machines the list waits while any of them is still on
    /// its way, so a cold launch shows skeletons rather than "No Workspaces".
    static func resolve(
        scope: AidenWorkspacesListScope,
        hosts: [HostLoad],
        rowCount: Int,
        hasArchivedWorkspaces: Bool = false
    ) -> AidenWorkspacesListPlaceholder {
        if rowCount > 0 { return .none }
        let isWaiting = hosts.contains(where: \.isWaiting)
        switch scope {
        case .active:
            if isWaiting { return .loading }
        case .archived:
            // Which workspaces are archived is this device's, but the rows
            // themselves come from the computer's list: with archived ids
            // and no list yet, they are on their way, not missing.
            if isWaiting, hasArchivedWorkspaces { return .loading }
        }
        return .empty(scope)
    }
}
