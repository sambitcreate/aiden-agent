import SwiftUI

struct AidenWorkspacesDirectoryView: View {
    @Bindable var coordinator: AidenRemoteCoordinator
    @Bindable var archiveStore: AidenWorkspaceArchiveStore
    /// This list is the Workspaces tab's root: rows push routes and the
    /// toolbar carries compose.
    let tabChrome: AidenWorkspacesTabChrome
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @State private var scope: AidenWorkspacesListScope = .active
    @State private var isShowingFolderBrowser = false
    @State private var isShowingNewWorkspace = false
    @State private var isConfirmingScratch = false
    @State private var newWorkspaceName = ""
    @State private var workspacePendingRename: AidenWorkspace?
    @State private var workspacePendingFirstArchive: AidenWorkspace?
    @State private var workspacePendingRemoval: AidenWorkspace?
    @State private var renameText = ""
    @State private var retainedRenameDraftWorkspaceID: String?
    /// Why a rename or removal sent nothing.
    @State private var refusalNotice: String?
    @State private var hapticScope = UUID()
    @AppStorage(AidenWorkspaceDefaultApplication.permissionKey) private var defaultWorkspacePermissionRaw =
        AidenWorkspacePermission.ask.rawValue

    private var archivedWorkspaceIDs: Set<String> {
        archiveStore.archivedWorkspaceIDs(for: coordinator.defaultInstanceId)
    }

    // Chats without a workspace live under Chats in the sidebar, not here.
    private var activeWorkspaces: [AidenWorkspace] {
        AidenNoWorkspace.choices(coordinator.workspaces).filter { !archivedWorkspaceIDs.contains($0.id) }
    }

    private var archivedWorkspaces: [AidenWorkspace] {
        AidenNoWorkspace.choices(coordinator.workspaces).filter { archivedWorkspaceIDs.contains($0.id) }
    }

    private var placeholder: AidenWorkspacesListPlaceholder {
        AidenWorkspacesListPlaceholder.resolve(
            scope: scope,
            connectionState: coordinator.connectionState,
            hasLoadedWorkspaces: !coordinator.workspaces.isEmpty,
            rowCount: scope == .active ? activeWorkspaces.count : archivedWorkspaces.count,
            hasArchivedWorkspaces: !archivedWorkspaceIDs.isEmpty
        )
    }

    /// Every shown machine's workspaces in `scope`: the strip, then each
    /// machine's under its name when the strip says All. Skeletons hold the
    /// list while any shown machine is still bringing its first one, sections
    /// or not. The selected machine's rows keep their actions; another
    /// machine's open its page, where Settings works on it, or unarchive.
    @ViewBuilder
    private func machineRows(_ machines: AidenWorkspacesTabMachines, scope: AidenWorkspacesListScope) -> some View {
        AidenMachineStrip(
            labels: machines.roster.tabMachines, offline: machines.roster.offlineIDs, filter: machines.filter
        )
        .listRowInsets(EdgeInsets(top: AidenSpacing.xs, leading: 0, bottom: AidenSpacing.xs, trailing: 0))
        .listRowSeparator(.hidden)
        .listRowBackground(Color.clear)
        placeholderRows(machines.placeholder(for: scope))
        ForEach(machines.sections(for: scope)) { section in
            if !section.rows.isEmpty {
                Section {
                    ForEach(section.rows) { row in
                        machineRow(row, scope: scope, card: .only)
                    }
                } header: {
                    VStack(alignment: .leading, spacing: 2) {
                        if machines.filter.wrappedValue == .all {
                            AidenListSectionHeader(title: machines.roster.labels[section.instanceId]?.name ?? "")
                        }
                        AidenMachineSectionStatus(
                            coordinator: coordinator,
                            instanceId: section.instanceId,
                            savedListName: String(localized: "workspaces")
                        )
                        .textCase(nil)
                        .padding(.horizontal, AidenSpacing.xl)
                        .padding(.bottom, AidenSpacing.s)
                    }
                    // The header row is this stack, so the zero inset goes
                    // here for its titles to line up with the other lists'.
                    .listRowInsets(EdgeInsets())
                }
            }
        }
    }

    /// A rename or removal that sent nothing, or the first listed workspace a
    /// computer refused a change to: the quiet note the workspace page shows,
    /// named here because the list holds many workspaces.
    private var listNotice: (message: String, dismiss: @MainActor () -> Void)? {
        if let refusal = refusalNotice { return (refusal, { refusalNotice = nil }) }
        let notices = coordinator.workspaceSaveNotices.sorted { $0.key.objectId < $1.key.objectId }
        for (id, notice) in notices {
            guard
                let workspace = coordinator.hosts.connection(for: id.instanceId)?
                    .workspaces.first(where: { $0.id == id.objectId })
            else { continue }
            return ("\(workspace.name): \(notice)", { coordinator.dismissWorkspaceSaveNotice(id) })
        }
        return nil
    }

    /// The default machine's context for a rename or removal from this list,
    /// which joins that workspace's queue of Workspace Settings changes.
    private var ownerContext: AidenRemoteRequestContext? {
        guard let instanceId = coordinator.defaultInstanceId else { return nil }
        return try? coordinator.ownerContext(for: instanceId)
    }

    private static let refusal = String(
        localized: "Nothing was sent: this workspace or its computer changed. Pull to refresh and try again.")

    /// Shows why a tap sent nothing, with a warning haptic, and reads it to
    /// VoiceOver, since focus stays on the row the person acted on.
    private func refuse(_ notice: String) {
        refusalNotice = notice
        coordinator.haptics.play(.warning, scope: hapticScope)
        UIAccessibility.post(notification: .announcement, argument: notice)
    }

    /// Active or Archived, under the large title. Archive is this device's, so
    /// switching never waits on the computer.
    private var scopePicker: some View {
        Picker("Show", selection: $scope.animation(reduceMotion ? nil : .snappy(duration: 0.22))) {
            ForEach(AidenWorkspacesListScope.allCases) { scope in
                Text(scope.title).tag(scope)
            }
        }
        .pickerStyle(.segmented)
        .accessibilityIdentifier("workspaces-scope")
        .listRowInsets(
            EdgeInsets(
                top: AidenSpacing.xs, leading: AidenListRowBackground.cardInset, bottom: AidenSpacing.s,
                trailing: AidenListRowBackground.cardInset)
        )
        .listRowSeparator(.hidden)
        .listRowBackground(Color.clear)
    }

    @ViewBuilder
    private func placeholderRows(_ placeholder: AidenWorkspacesListPlaceholder) -> some View {
        switch placeholder {
        case .none:
            EmptyView()
        case .loading:
            ForEach(0..<3, id: \.self) { index in
                AidenSkeletonRow(titleWidth: [0.5, 0.62, 0.42][index])
                    .padding(.vertical, AidenSpacing.m)
                    .aidenListCardRow(.only)
                    .accessibilityElement(children: .ignore)
                    .accessibilityLabel("Loading workspaces")
                    .accessibilityHidden(index > 0)
            }
        case .empty(.active):
            ContentUnavailableView(
                "No Workspaces",
                image: AidenChromeSymbols.workspaces,
                description: Text("Create a workspace or add a folder to get started.")
            )
            .listRowBackground(Color.clear)
            .listRowSeparator(.hidden)
        case .empty(.archived):
            ContentUnavailableView(
                "No Archived Workspaces",
                systemImage: "archivebox",
                description: Text("Workspaces archived on this device appear here.")
            )
            .listRowBackground(Color.clear)
            .listRowSeparator(.hidden)
        }
    }

    var body: some View {
        List {
            scopePicker
            if let notice = listNotice {
                AidenWorkspaceSaveNoticeRow(message: notice.message, onDismiss: notice.dismiss)
                    .listRowInsets(
                        EdgeInsets(
                            top: 0,
                            leading: AidenListRowBackground.cardInset + AidenSpacing.s,
                            bottom: 0,
                            trailing: AidenListRowBackground.cardInset + AidenSpacing.s
                        )
                    )
                    .listRowSeparator(.hidden)
                    .listRowBackground(Color.clear)
            }
            switch scope {
            case .active:
                if let machines = tabChrome.machines {
                    machineRows(machines, scope: .active)
                } else {
                    placeholderRows(placeholder)
                    ForEach(activeWorkspaces) { workspace in
                        interactiveRow(workspace, isArchived: false, scrollRow: AnyHashable(workspace.id), card: .only)
                    }
                }
            case .archived:
                if let machines = tabChrome.machines {
                    machineRows(machines, scope: .archived)
                } else {
                    placeholderRows(placeholder)
                    ForEach(archivedWorkspaces) { workspace in
                        interactiveRow(workspace, isArchived: true, card: .only)
                    }
                }
                // A row on the canvas rather than a section footer, which a
                // plain list draws on its own opaque band.
                Text("Archived workspaces and their chats are hidden only on this device.")
                    .font(.footnote)
                    .foregroundStyle(palette.secondary)
                    .listRowInsets(
                        EdgeInsets(
                            top: 0,
                            leading: AidenListRowBackground.cardInset + AidenSpacing.s,
                            bottom: 0,
                            trailing: AidenListRowBackground.cardInset + AidenSpacing.s
                        )
                    )
                    .listRowSeparator(.hidden)
                    .listRowBackground(Color.clear)
            }
        }
        .listRowSpacing(AidenSpacing.s)
        .listStyle(.plain)
        .listSectionSpacing(AidenSpacing.l)
        .aidenKeepsListScroll()
        .scrollContentBackground(.hidden)
        .background { palette.canvas.ignoresSafeArea() }
        .navigationTitle("Workspaces")
        .navigationBarTitleDisplayMode(.automatic)
        .refreshable {
            if let machines = tabChrome.machines {
                await machines.refresh()
            } else {
                await coordinator.refreshWorkspaces()
            }
        }
        .onAppear { coordinator.haptics.activate(scope: hapticScope) }
        .onDisappear { coordinator.haptics.deactivate(scope: hapticScope) }
        .toolbar {
            ToolbarItem(placement: .primaryAction) { addWorkspaceMenu }
            ToolbarSpacer(.fixed, placement: .primaryAction)
            ToolbarItem(placement: .primaryAction) {
                AidenNewWorkComposeButton(
                    flow: tabChrome.newWork,
                    preferredMachine: tabChrome.composeMachine,
                    offersHiddenMachines: true
                )
            }
            .aidenKeptLongestInBar()
        }
        .sheet(isPresented: $isShowingFolderBrowser) {
            AidenFolderBrowserView(coordinator: coordinator) { workspace in
                Task {
                    let application = await applyGlobalDefault(to: workspace)
                    coordinator.haptics.play(
                        application.feedback,
                        scope: hapticScope,
                        dedupeKey: "workspace-folder-add:\(workspace.id):\(workspace.revision)"
                    )
                    isShowingFolderBrowser = false
                }
            }
        }
        .alert("New Workspace", isPresented: $isShowingNewWorkspace) {
            TextField("Workspace name", text: $newWorkspaceName)
            Button("Cancel", role: .cancel) {}
            Button("Create") {
                let name = newWorkspaceName.trimmingCharacters(in: .whitespacesAndNewlines)
                Task {
                    let outcome = await coordinator.createWorkspaceOutcome(.folderless(name: name))
                    if case .success(let workspace) = outcome {
                        let application = await applyGlobalDefault(to: workspace)
                        coordinator.haptics.play(
                            application.feedback, scope: hapticScope,
                            dedupeKey: "workspace-create:\(workspace.id):\(workspace.revision)")
                    } else if outcome.isDefinitiveFailure {
                        coordinator.haptics.play(.error, scope: hapticScope)
                    }
                }
            }
            .disabled(newWorkspaceName.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
        } message: {
            Text("Creates a workspace registry entry without a folder. You can add a folder later from Aiden Agent.")
        }
        .confirmationDialog(
            "Create a managed scratch workspace?",
            isPresented: $isConfirmingScratch,
            titleVisibility: .visible
        ) {
            Button("Create Managed Scratch") {
                Task {
                    let outcome = await coordinator.createWorkspaceOutcome(.scratch)
                    if case .success(let workspace) = outcome {
                        let application = await applyGlobalDefault(to: workspace)
                        coordinator.haptics.play(
                            application.feedback, scope: hapticScope,
                            dedupeKey: "workspace-create:\(workspace.id):\(workspace.revision)")
                    } else if outcome.isDefinitiveFailure {
                        coordinator.haptics.play(.error, scope: hapticScope)
                    }
                }
            }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("Aiden Agent will create and manage the worktree on your computer.")
        }
        .alert(
            "Rename Workspace",
            isPresented: Binding(
                get: { workspacePendingRename != nil },
                set: { if !$0 { workspacePendingRename = nil } }
            )
        ) {
            TextField("Workspace name", text: $renameText)
            Button("Cancel", role: .cancel) {
                retainedRenameDraftWorkspaceID = nil
                workspacePendingRename = nil
            }
            Button("Rename") {
                guard let workspace = workspacePendingRename else { return }
                let trimmedName = renameText.trimmingCharacters(in: .whitespacesAndNewlines)
                workspacePendingRename = nil
                // The new name shows at once and queues behind this phone's
                // other changes to the workspace; a refusal puts the old name
                // back with a notice, and the typed name stays for a retry.
                guard let context = ownerContext,
                    let save = coordinator.enqueueWorkspaceSave(workspace, name: trimmedName, on: context)
                else {
                    refuse(Self.refusal)
                    return
                }
                coordinator.haptics.play(
                    .success, scope: hapticScope, dedupeKey: "workspace-rename:\(workspace.id):\(trimmedName)")
                Task {
                    if case .success = await save.value { retainedRenameDraftWorkspaceID = nil }
                }
            }
            .disabled(
                renameText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                    || renameText.trimmingCharacters(in: .whitespacesAndNewlines) == workspacePendingRename?.name
                    || coordinator.connectionState != .connected
            )
        } message: {
            Text(
                "This updates the workspace name in Aiden Agent on your computer and paired clients. It does not rename the folder on disk."
            )
        }
        .alert(
            "Archive on This Device?",
            isPresented: Binding(
                get: { workspacePendingFirstArchive != nil },
                set: { if !$0 { workspacePendingFirstArchive = nil } }
            )
        ) {
            Button("Cancel", role: .cancel) { workspacePendingFirstArchive = nil }
            Button("Archive on This Device") {
                guard let workspace = workspacePendingFirstArchive else { return }
                archiveStore.acknowledgeDeviceOnlyArchive()
                archiveStore.archive(
                    workspaceID: workspace.id,
                    instanceID: coordinator.defaultInstanceId
                )
                workspacePendingFirstArchive = nil
            }
        } message: {
            Text(
                "This hides the workspace and its chats only on this iPhone or iPad. It stays available in Aiden Agent on your computer and on other devices."
            )
        }
        .alert(
            "Remove from Aiden Agent?",
            isPresented: Binding(
                get: { workspacePendingRemoval != nil },
                set: { if !$0 { workspacePendingRemoval = nil } }
            )
        ) {
            Button("Cancel", role: .cancel) { workspacePendingRemoval = nil }
            Button("Remove from Aiden Agent", role: .destructive) {
                guard let workspace = workspacePendingRemoval else { return }
                workspacePendingRemoval = nil
                // The row goes at once and the removal queues behind this
                // phone's other changes to the workspace; a refusal brings
                // the row back with a notice.
                guard let context = ownerContext,
                    let removal = coordinator.enqueueWorkspaceRemoval(workspace, on: context)
                else {
                    refuse(Self.refusal)
                    return
                }
                coordinator.haptics.play(
                    .success, scope: hapticScope, dedupeKey: "workspace-remove:\(workspace.id):\(workspace.revision)")
                Task {
                    guard case .success = await removal.value else { return }
                    archiveStore.forget(workspaceID: workspace.id, instanceID: context.instanceId)
                }
            }
            .disabled(coordinator.connectionState != .connected)
        } message: {
            Text(
                "This unregisters the workspace from Aiden Agent and paired clients. Its folder, files, and chats stay on your computer, but its chats will no longer be listed. Delete the folder separately in your system file manager if you no longer need it."
            )
        }
    }

    private var addWorkspaceMenu: some View {
        Menu {
            Button {
                newWorkspaceName = ""
                isShowingNewWorkspace = true
            } label: {
                Label("New Workspace", systemImage: "folder.badge.plus")
            }

            Button {
                isConfirmingScratch = true
            } label: {
                Label("New Managed Scratch", systemImage: "hammer")
            }

            Button {
                isShowingFolderBrowser = true
            } label: {
                Label("Add Folder", systemImage: "folder.badge.plus")
            }
        } label: {
            // The bar shows only the icon; the title is what the menu reads
            // when the bar folds this into its overflow beside the detail.
            Label("Add Workspace", systemImage: "plus")
        }
        .accessibilityLabel("Add workspace")
    }

    /// A workspace on any machine: the default machine's can be changed from
    /// here, another's only opened, or unarchived on this device.
    @ViewBuilder
    private func machineRow(
        _ row: AidenMachineWorkspaceRow, scope: AidenWorkspacesListScope, card: AidenListCardPosition?
    ) -> some View {
        if row.id.instanceId == coordinator.defaultInstanceId {
            interactiveRow(row.workspace, isArchived: scope == .archived, scrollRow: AnyHashable(row.id), card: card)
        } else if scope == .archived {
            AidenWorkspaceInteractiveRow(
                coordinator: coordinator,
                workspace: row.workspace,
                isArchived: true,
                tabChrome: tabChrome,
                scrollRow: AnyHashable(row.id),
                card: card,
                onRename: nil,
                onToggleArchive: {
                    archiveStore.unarchive(workspaceID: row.workspace.id, instanceID: row.id.instanceId)
                },
                onRemove: nil
            )
        } else {
            AidenWorkspaceOpenRow(
                workspace: row.workspace,
                route: .workspace(row.id),
                tabChrome: tabChrome,
                scrollRow: AnyHashable(row.id),
                card: card
            )
            .contextMenu { AidenDrawerPinButton(pin: AidenDrawerPin(kind: .workspace, id: row.id)) }
        }
    }

    private func interactiveRow(
        _ workspace: AidenWorkspace, isArchived: Bool, scrollRow: AnyHashable? = nil, card: AidenListCardPosition? = nil
    ) -> some View {
        AidenWorkspaceInteractiveRow(
            coordinator: coordinator,
            workspace: workspace,
            isArchived: isArchived,
            tabChrome: tabChrome,
            scrollRow: scrollRow,
            card: card,
            onRename: { requestRename(workspace) },
            onToggleArchive: { toggleArchive(workspace, isArchived: isArchived) },
            onRemove: workspace.isManagedWorktree || coordinator.workspaces.count <= 1
                ? nil
                : { workspacePendingRemoval = workspace }
        )
    }

    private func requestRename(_ workspace: AidenWorkspace) {
        if retainedRenameDraftWorkspaceID != workspace.id {
            renameText = workspace.name
        }
        retainedRenameDraftWorkspaceID = workspace.id
        workspacePendingRename = workspace
    }

    private func toggleArchive(_ workspace: AidenWorkspace, isArchived: Bool) {
        if isArchived {
            archiveStore.unarchive(
                workspaceID: workspace.id,
                instanceID: coordinator.defaultInstanceId
            )
        } else if archiveStore.hasAcknowledgedDeviceOnlyArchive {
            archiveStore.archive(
                workspaceID: workspace.id,
                instanceID: coordinator.defaultInstanceId
            )
        } else {
            workspacePendingFirstArchive = workspace
        }
    }

    @MainActor
    private func applyGlobalDefault(to workspace: AidenWorkspace) async -> AidenWorkspaceDefaultApplication {
        let permission = AidenWorkspacePermission(rawValue: defaultWorkspacePermissionRaw) ?? .ask
        return await .applying(permission, to: workspace) {
            await coordinator.updateWorkspace(workspace, permission: $0)
        }
    }
}

private struct AidenWorkspaceInteractiveRow: View {
    @Environment(\.aidenPalette) private var palette
    @Bindable var coordinator: AidenRemoteCoordinator
    let workspace: AidenWorkspace
    let isArchived: Bool
    let tabChrome: AidenWorkspacesTabChrome
    let scrollRow: AnyHashable?
    let card: AidenListCardPosition?
    /// Nil on another machine's row, which this list can only unarchive.
    let onRename: (() -> Void)?
    let onToggleArchive: () -> Void
    let onRemove: (() -> Void)?

    // Rename and Remove queue behind this phone's other changes, so a request
    // already on its way never greys them out.
    private var serverMutationDisabled: Bool {
        coordinator.connectionState != .connected
    }

    var body: some View {
        Group {
            if isArchived {
                Button(action: onToggleArchive) {
                    AidenWorkspaceRow(workspace: workspace)
                }
                .buttonStyle(.plain)
                .accessibilityHint("Unarchives this workspace on this device.")
                .aidenListCardRow(card)
            } else {
                AidenWorkspaceOpenRow(
                    workspace: workspace, route: tabChrome.route(workspace), tabChrome: tabChrome, scrollRow: scrollRow,
                    card: card)
            }
        }
        .swipeActions(edge: .leading, allowsFullSwipe: false) {
            if let onRename {
                Button(action: onRename) {
                    Label("Rename", systemImage: "pencil")
                }
                .disabled(serverMutationDisabled)
                .tint(palette.fillAccent)
            }
        }
        .swipeActions(edge: .trailing, allowsFullSwipe: false) {
            if let onRemove {
                Button(role: .destructive, action: onRemove) {
                    Label("Remove from Agent", systemImage: "minus.circle")
                }
                .disabled(serverMutationDisabled)
                .tint(palette.fillDanger)
            }

            Button(action: onToggleArchive) {
                Label(
                    isArchived ? "Unarchive" : "Archive",
                    systemImage: isArchived ? "tray.and.arrow.up" : "archivebox"
                )
            }
            .tint(palette.warning)
        }
        .contextMenu {
            if !isArchived, case .workspace(let id) = tabChrome.route(workspace) {
                AidenDrawerPinButton(pin: AidenDrawerPin(kind: .workspace, id: id))
            }

            if let onRename {
                Button(action: onRename) {
                    Label("Rename", systemImage: "pencil")
                }
                .disabled(serverMutationDisabled)
            }

            Button(action: onToggleArchive) {
                Label(
                    isArchived ? "Unarchive on This Device" : "Archive on This Device",
                    systemImage: isArchived ? "tray.and.arrow.up" : "archivebox"
                )
            }

            if let onRemove {
                Divider()
                Button(role: .destructive, action: onRemove) {
                    Label("Remove from Aiden Agent", systemImage: "minus.circle")
                }
                .disabled(serverMutationDisabled)
            }
        }
        .accessibilityActions {
            if let onRename {
                Button("Rename workspace", action: onRename)
            }
            Button(action: onToggleArchive) {
                Text(isArchived ? "Unarchive on this device" : "Archive on this device")
            }
        }
    }
}

struct AidenWorkspaceRow: View {
    let workspace: AidenWorkspace
    @Environment(\.aidenPalette) private var palette
    // The folder sits in the mark column the other lists use, at a size that
    // grows with the text but never outgrows its column.
    @ScaledMetric(relativeTo: .body) private var scaledMarkSize: CGFloat = 24
    private var markSize: CGFloat { min(scaledMarkSize, 40) }

    private var detail: String { AidenWorkspaceRowDetail.text(for: workspace) }

    var body: some View {
        AidenListRowLayout(isStacked: false, hasSummary: true, markStyle: .avatar(markSize)) {
            Image(
                systemName: workspace.isManagedWorktree
                    ? "hammer" : workspace.hasFolder ? "folder" : "folder.badge.questionmark"
            )
            .resizable()
            .scaledToFit()
            .frame(width: markSize * 0.8, height: markSize * 0.8)
            .foregroundStyle(palette.secondary)
            .accessibilityHidden(true)
        } title: {
            Text(workspace.name)
                .font(.body)
                .foregroundStyle(palette.foreground)
                .lineLimit(1)
        } summary: {
            Text(detail)
                .font(.subheadline)
                .foregroundStyle(palette.secondary)
                .lineLimit(1)
        } trailing: {
            EmptyView()
        }
        .accessibilityElement(children: .combine)
    }
}

/// A workspace row that opens its page on the Workspaces tab. The tab is a
/// split view at every width, so the row goes through the tab's navigation
/// rather than a link that pushes on the stack it sits in. On a stack it reads
/// as a link; beside the page it opened it's highlighted.
private struct AidenWorkspaceOpenRow: View {
    @Environment(\.aidenPalette) private var palette
    let workspace: AidenWorkspace
    let route: AidenAppRoute
    let tabChrome: AidenWorkspacesTabChrome
    /// The row's identity in a list that keeps its place across a fold.
    var scrollRow: AnyHashable? = nil
    /// The row's place in its section's card.
    var card: AidenListCardPosition? = nil

    private var isSelected: Bool { tabChrome.selection == route }

    var body: some View {
        Button {
            tabChrome.onOpen(route)
        } label: {
            AidenWorkspaceRow(workspace: workspace)
                .contentShape(Rectangle())
                .aidenListScrollRow(scrollRow)
        }
        .buttonStyle(.plain)
        .aidenListCardRow(card, isSelected: tabChrome.besideList && isSelected)
        .accessibilityAddTraits(isSelected ? [.isSelected, .isButton] : .isButton)
    }
}
