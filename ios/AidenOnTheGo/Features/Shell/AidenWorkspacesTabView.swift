import SwiftUI

/// What the Workspaces list needs from its tab.
struct AidenWorkspacesTabChrome {
    let route: (AidenWorkspace) -> AidenAppRoute
    /// The Inbox's compose: with several machines it starts on a picker.
    let newWork: AidenNewWorkChatFlow
    /// Set with more than one machine shown: every shown machine's workspaces.
    var machines: AidenWorkspacesTabMachines? = nil
    /// The list is beside the workspace it opened rather than under it.
    var besideList = false
    /// The route open beside the list, whose row is highlighted. Nil on a stack.
    var selection: AidenAppRoute? = nil
    /// Opens a row's route on the tab.
    var onOpen: (AidenAppRoute) -> Void = { _ in }

    /// Where compose starts: the machine the strip is filtered to, else the default.
    var composeMachine: String? {
        guard case .machine(let instanceId)? = machines?.filter.wrappedValue else { return nil }
        return instanceId
    }
}

/// Every shown machine's workspaces, under the Inbox's machine filter.
struct AidenWorkspacesTabMachines {
    let roster: AidenMachineRoster
    let filter: Binding<AidenMachineFilter>
    /// Active rows, by machine.
    let sections: [AidenMachineSection<AidenMachineWorkspaceRow>]
    /// Reads every shown machine's list again.
    let refresh: () async -> Void
    /// Rows archived on this device, by machine, grouped as `sections` are.
    var archivedSections: [AidenMachineSection<AidenMachineWorkspaceRow>] = []
    /// Every machine the filter shows, rows or not, so one still connecting
    /// holds skeletons under All before it has a section.
    var hosts: [AidenWorkspacesListPlaceholder.HostLoad] = []
    /// Whether this device has archived anything on a machine the filter shows.
    var hasArchivedWorkspaces = false

    func sections(for scope: AidenWorkspacesListScope) -> [AidenMachineSection<AidenMachineWorkspaceRow>] {
        scope == .active ? sections : archivedSections
    }

    func placeholder(for scope: AidenWorkspacesListScope) -> AidenWorkspacesListPlaceholder {
        AidenWorkspacesListPlaceholder.resolve(
            scope: scope,
            hosts: hosts,
            rowCount: sections(for: scope).reduce(0) { $0 + $1.rows.count },
            hasArchivedWorkspaces: hasArchivedWorkspaces
        )
    }
}

extension AidenWorkspacesTabMachines {
    /// The store's machines under its filter, less what's archived here in
    /// Active and only that in Archived.
    @MainActor
    init(store: AidenUnifiedInboxStore, archive: AidenWorkspaceArchiveStore, refresh: @escaping () async -> Void) {
        let isArchived = { (instanceId: String, workspaceId: String) in
            archive.isArchived(workspaceID: workspaceId, instanceID: instanceId)
        }
        self.init(
            roster: store.roster,
            filter: Binding(get: { store.filter }, set: { store.filter = $0 }),
            sections: store.workspaceSections(.active, isArchived: isArchived),
            refresh: refresh,
            archivedSections: store.workspaceSections(.archived, isArchived: isArchived),
            hosts: store.workspaceHostLoads(),
            hasArchivedWorkspaces: store.workspaceMachineIDs.contains { !archive.archivedWorkspaceIDs(for: $0).isEmpty }
        )
    }
}

/// The workspace list as a tab root. With more than one machine it lists every
/// machine's workspaces, by machine under All.
struct AidenWorkspacesTabView: View {
    @Bindable var coordinator: AidenRemoteCoordinator
    let store: AidenUnifiedInboxStore
    let newWork: AidenNewWorkChatFlow
    var besideList = false
    var selection: AidenAppRoute? = nil
    var onAddComputer: (() -> Void)? = nil
    var onOpen: (AidenAppRoute) -> Void = { _ in }

    /// A row of the single-machine list, which shows only the default machine's
    /// workspaces (`coordinator.workspaces`). Grouped rows carry their own id.
    private func route(_ workspace: AidenWorkspace) -> AidenAppRoute {
        let installation = coordinator.installationStore.activeInstallation
        return .workspace(AidenHostObjectID(
            instanceId: installation?.id ?? "",
            deviceId: installation?.deviceId ?? "",
            objectId: workspace.id
        ))
    }

    private var machines: AidenWorkspacesTabMachines? {
        guard store.roster.showsTabStrip else { return nil }
        let shown = store.roster.tabMachines.map(\.instanceId)
        return AidenWorkspacesTabMachines(
            store: store,
            archive: coordinator.workspaceArchiveStore,
            refresh: { [coordinator] in
                await coordinator.refreshWorkspaces()
                for instanceId in shown where instanceId != coordinator.defaultInstanceId {
                    try? await coordinator.hosts.connection(for: instanceId)?.refreshWorkspacesForPoll()
                }
            }
        )
    }

    var body: some View {
        if coordinator.installationStore.installations.isEmpty, let onAddComputer {
            AidenNoComputersEmptyView(surface: .workspaces, onAddComputer: onAddComputer)
                .navigationTitle("Workspaces")
        } else {
            let machines = machines
            AidenWorkspacesDirectoryView(
                coordinator: coordinator,
                archiveStore: coordinator.workspaceArchiveStore,
                tabChrome: AidenWorkspacesTabChrome(
                    route: route,
                    newWork: newWork,
                    machines: machines,
                    besideList: besideList,
                    selection: selection,
                    onOpen: onOpen
                )
            )
            .safeAreaInset(edge: .top, spacing: 0) {
                // Grouped, each machine says its own state under its name.
                if machines == nil {
                    AidenConnectionNotice(coordinator: coordinator)
                }
            }
        }
    }
}

/// Offline and connecting, on a plain surface. A failure the person has to act
/// on is `AidenConnectionRecoveryView`'s, so this stays out of its way.
struct AidenConnectionNotice: View {
    let coordinator: AidenRemoteCoordinator

    @Environment(\.aidenPalette) private var palette
    @State private var showsConnecting = false

    var body: some View {
        Group {
            if coordinator.connectionIssue != nil {
                EmptyView()
            } else if case .offline(let message) = coordinator.connectionState {
                HStack(spacing: 8) {
                    Image(systemName: "wifi.slash")
                    Text(message)
                        .font(.footnote)
                        .lineLimit(2)
                    Spacer(minLength: 4)
                    Button("Retry") {
                        Task { await coordinator.connectActiveInstallation() }
                    }
                    .font(.footnote.bold())
                }
                .padding(.horizontal, 16)
                .padding(.vertical, 8)
                .background(palette.raised)
                .accessibilityElement(children: .combine)
            } else if showsConnecting {
                // Shown only on the single-machine list, whose one machine is the selected one.
                AidenConnectingHint(installationName: coordinator.installationStore.activeInstallation?.name)
            }
        }
        .task(id: coordinator.connectionState) {
            // Fast reconnects finish before the hint would only flash.
            showsConnecting = false
            guard coordinator.connectionState == .connecting else { return }
            try? await Task.sleep(for: .milliseconds(600))
            guard !Task.isCancelled else { return }
            showsConnecting = coordinator.connectionState == .connecting
        }
    }
}

enum AidenWorkspaceRoute {
    /// The workspace a route points at, on its own machine. Machines can share
    /// workspace IDs, so it's looked up on that machine's list and never the
    /// selected one's. An older pairing of the machine finds nothing.
    @MainActor
    static func workspace(for id: AidenHostObjectID, coordinator: AidenRemoteCoordinator) -> AidenWorkspace? {
        guard let connection = coordinator.hosts.connection(for: id.instanceId),
              connection.installation.deviceId == id.deviceId,
              !coordinator.workspaceArchiveStore.isArchived(workspaceID: id.objectId, instanceID: id.instanceId) else {
            return nil
        }
        // A hidden home has no page of its own (no chat list, settings or Remove).
        return connection.workspaces.first { $0.id == id.objectId && !$0.noWorkspace }
    }
}

/// A pushed workspace page, on the workspace's own machine whichever is selected.
struct AidenWorkspaceRouteView: View {
    @Bindable var coordinator: AidenRemoteCoordinator
    let id: AidenHostObjectID
    /// The machine's chat summaries, which say which of the workspace's chats run.
    var chatSummaries: [AidenChatSummary] = []
    let onRemoved: () -> Void
    let onChatUpdated: @MainActor (AidenChat) -> Void
    let onChatRemoved: @MainActor (String) -> Void
    /// Opens a chat the workspace just made, over the workspace.
    let onOpenChat: @MainActor (AidenHostObjectID) -> Void

    @Environment(\.aidenPalette) private var palette

    private var connection: AidenHostConnection? {
        coordinator.hosts.connection(for: id.instanceId)
    }

    private var isLoadingWorkspaces: Bool {
        guard let connection else { return false }
        return connection.connectionState == .connecting && connection.workspaces.isEmpty
    }

    private var unavailableMessage: String {
        guard let connection, connection.installation.deviceId == id.deviceId else {
            return String(localized: "This computer is no longer paired. Pair it again to open this workspace.")
        }
        return String(localized: "This workspace is no longer available on \(connection.installation.name).")
    }

    var body: some View {
        if let workspace = AidenWorkspaceRoute.workspace(for: id, coordinator: coordinator),
           let owner = try? connection?.requestContext(scope: .owner) {
            AidenWorkspaceDetailView(
                coordinator: coordinator,
                workspace: workspace,
                owner: owner,
                chatRowStates: AidenWorkspaceChatRowStates.states(summaries: chatSummaries, workspaceId: workspace.id),
                onRemoved: onRemoved,
                onChatUpdated: onChatUpdated,
                onChatRemoved: onChatRemoved,
                onOpenChat: onOpenChat
            )
            // Keyed by the workspace, not its revision: saving access or a
            // setting bumps the revision, and the page keeps its tool, sheet
            // and chat list across that rather than rebuilding.
            .id(workspace.id)
        } else if isLoadingWorkspaces {
            ProgressView()
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .background(palette.canvas.ignoresSafeArea())
        } else {
            ContentUnavailableView(
                "Workspace unavailable",
                image: AidenChromeSymbols.workspaces,
                description: Text(unavailableMessage)
            )
            .background(palette.canvas.ignoresSafeArea())
        }
    }
}

/// A quiet one-line connection status in place of a modal overlay.
struct AidenConnectingHint: View {
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.aidenTabPresence) private var tabPresence
    let installationName: String?
    @State private var dimmed = false

    var body: some View {
        HStack(spacing: 8) {
            Circle()
                .fill(palette.accent)
                .frame(width: 7, height: 7)
                .opacity(dimmed ? 0.35 : 1)
            Text(installationName.map { "Connecting to \($0)…" } ?? String(localized: "Connecting to Aiden Agent…"))
                .lineLimit(1)
        }
        .font(.footnote.weight(.medium))
        .foregroundStyle(palette.secondary)
        .frame(maxWidth: .infinity, minHeight: 28)
        .accessibilityElement(children: .combine)
        // The pulse runs only while its tab shows: a repeating animation in
        // a tab kept built but hidden would never let the app come to rest.
        .onChange(of: tabPresence.isShowing, initial: true) { _, isShowing in
            guard !reduceMotion else { return }
            if isShowing {
                withAnimation(.easeInOut(duration: 0.9).repeatForever(autoreverses: true)) { dimmed = true }
            } else {
                var still = Transaction()
                still.disablesAnimations = true
                withTransaction(still) { dimmed = false }
            }
        }
    }
}
