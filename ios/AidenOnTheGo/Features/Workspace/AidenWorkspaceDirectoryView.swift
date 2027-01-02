import SwiftUI

struct AidenWorkspacesDirectoryView: View {
    @Bindable var coordinator: AidenRemoteCoordinator
    @Bindable var archiveStore: AidenWorkspaceArchiveStore
    /// This list is the Workspaces tab's root: rows push routes and the
    /// toolbar carries compose.
    let tabChrome: AidenWorkspacesTabChrome
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @State private var showsArchived = false
    private static let archivedRow = "workspaces-archived"
    @State private var isAdding = false
    @State private var prompt = AidenWorkspacePromptMachine()
    @State private var renameText = ""
    /// Why a rename or removal sent nothing.
    @State private var refusalNotice: String?
    @State private var hapticScope = UUID()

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

    private func placeholder(for scope: AidenWorkspacesListScope) -> AidenWorkspacesListPlaceholder {
        if let machines = tabChrome.machines { return machines.placeholder(for: scope) }
        return AidenWorkspacesListPlaceholder.resolve(
            scope: scope,
            connectionState: coordinator.connectionState,
            hasLoadedWorkspaces: !coordinator.workspaces.isEmpty,
            rowCount: scope == .active ? activeWorkspaces.count : archivedWorkspaces.count,
            hasArchivedWorkspaces: !archivedWorkspaceIDs.isEmpty
        )
    }

    private var archivedCount: Int {
        guard let machines = tabChrome.machines else { return archivedWorkspaces.count }
        return machines.sections(for: .archived).reduce(0) { $0 + $1.rows.count }
    }

    /// The workspaces in `scope`: each shown machine's under its name when the
    /// strip says All, or the one machine's. The selected machine's rows keep
    /// their actions; another machine's open its page, where Settings works on
    /// it, or unarchive.
    @ViewBuilder
    private func rows(_ scope: AidenWorkspacesListScope) -> some View {
        placeholderRows(placeholder(for: scope))
        if let machines = tabChrome.machines {
            ForEach(machines.sections(for: scope)) { section in
                if !section.rows.isEmpty {
                    Section {
                        ForEach(section.rows) { machineRow($0, scope: scope) }
                    } header: {
                        machineHeader(section.instanceId, machines: machines)
                    }
                }
            }
        } else {
            ForEach(scope == .active ? activeWorkspaces : archivedWorkspaces) { workspace in
                interactiveRow(
                    workspace,
                    isArchived: scope == .archived,
                    scrollRow: scope == .active ? AnyHashable(workspace.id) : nil
                )
            }
        }
    }

    private func machineHeader(_ instanceId: String, machines: AidenWorkspacesTabMachines) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            if machines.filter.wrappedValue == .all {
                AidenListSectionHeader(title: machines.roster.labels[instanceId]?.name ?? "")
            }
            AidenMachineSectionStatus(
                coordinator: coordinator,
                instanceId: instanceId,
                savedListName: String(localized: "workspaces")
            )
            .textCase(nil)
            .padding(.horizontal, AidenSpacing.xl)
            .padding(.bottom, AidenSpacing.s)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(palette.canvas)
        // The header row is this stack, so the zero inset goes here for its
        // titles to line up with the other lists'.
        .listRowInsets(EdgeInsets())
    }

    /// What's archived on this device, folded under the list. Archive is this
    /// device's, so opening it never waits on the computer.
    @ViewBuilder private var archived: some View {
        let waiting = placeholder(for: .archived) == .loading
        if archivedCount > 0 || waiting {
            Section {
                Button {
                    withAidenMotion(.change, reduceMotion: reduceMotion) { showsArchived.toggle() }
                } label: {
                    HStack(spacing: AidenSpacing.s) {
                        AidenTextRow(title: String(localized: "Archived"))
                        if archivedCount > 0 {
                            Text("\(archivedCount)")
                                .aidenType(.rowValue)
                                .monospacedDigit()
                                .aidenValueTransition(Double(archivedCount))
                                .aidenAnimation(.change, value: archivedCount)
                        }
                        AidenDisclosureMark(isExpanded: showsArchived)
                    }
                    .foregroundStyle(palette.secondary)
                    .padding(.trailing, AidenSpacing.s)
                    .contentShape(Rectangle())
                }
                .buttonStyle(AidenTextRowButtonStyle())
                .aidenListRow()
                .accessibilityLabel(archivedCount > 0 ? Text("Archived, \(archivedCount)") : Text("Archived"))
                .accessibilityValue(showsArchived ? Text("Expanded") : Text("Collapsed"))
                .accessibilityIdentifier("workspaces-archived")
                .id(Self.archivedRow)
                if showsArchived {
                    // A row on the canvas rather than a section footer, which a
                    // plain list draws on its own opaque band.
                    Text("Hidden only on this device, with their chats. Tap one to bring it back.")
                        .aidenType(.footnote)
                        .foregroundStyle(palette.secondary)
                        .padding(.bottom, AidenSpacing.s)
                        .listRowInsets(EdgeInsets(top: 0, leading: AidenSpacing.xl, bottom: 0, trailing: AidenSpacing.xl))
                        .listRowSeparator(.hidden)
                        .listRowBackground(Color.clear)
                }
            }
            if showsArchived { rows(.archived) }
        }
    }

    /// A rename or removal that sent nothing, or the first listed workspace a
    /// computer refused a change to: the quiet note the workspace page shows,
    /// named here because the list holds many workspaces.
    private var listNotice: (message: String, dismiss: @MainActor () -> Void)? {
        if let refusal = refusalNotice { return (refusal, { refusalNotice = nil }) }
        let notices = coordinator.workspaceSaveNotices.sorted { $0.key.objectId < $1.key.objectId }
        for (id, notice) in notices {
            guard let workspace = coordinator.hosts.connection(for: id.instanceId)?
                .workspaces.first(where: { $0.id == id.objectId }) else { continue }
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

    private static let refusal = String(localized: "Nothing was sent: this workspace or its computer changed. Pull to refresh and try again.")

    /// Shows why a tap sent nothing, with a warning haptic, and reads it to
    /// VoiceOver, since focus stays on the row the person acted on.
    private func refuse(_ notice: String) {
        refusalNotice = notice
        coordinator.haptics.play(.warning, scope: hapticScope)
        UIAccessibility.post(notification: .announcement, argument: notice)
    }

    @ViewBuilder
    private func placeholderRows(_ placeholder: AidenWorkspacesListPlaceholder) -> some View {
        switch placeholder {
        case .none:
            EmptyView()
        case .loading:
            ForEach(0..<3, id: \.self) { index in
                AidenSkeletonRow(titleWidth: [0.5, 0.62, 0.42][index])
                    .padding(.horizontal, AidenSpacing.s - AidenSettingsTokens.rowHPadding)
                    .frame(minHeight: AidenSettingsTokens.twoLineRowMinHeight)
                    .aidenListRow()
                    .accessibilityElement(children: .ignore)
                    .accessibilityLabel("Loading workspaces")
                    .accessibilityHidden(index > 0)
            }
        case .empty(.active):
            AidenPlainNotice("No Workspaces", message: String(localized: "Create a workspace or add a folder to get started.")) {
                Button("Add workspace") { isAdding = true }
                    .buttonStyle(AidenCapsuleButtonStyle(kind: .primary))
            }
            .padding(.vertical, AidenSpacing.xxxl)
            .listRowBackground(Color.clear)
            .listRowSeparator(.hidden)
        case .empty(.archived):
            EmptyView()
        }
    }

    var body: some View {
        ScrollViewReader { proxy in
            list
                // Archived sits at the end of the list, so what it opens would
                // be under the tab bar.
                .onChange(of: showsArchived) { _, shown in
                    guard shown else { return }
                    withAidenMotion(.change, reduceMotion: reduceMotion) { proxy.scrollTo(Self.archivedRow, anchor: .top) }
                }
        }
    }

    private var list: some View {
        List {
            if let machines = tabChrome.machines {
                AidenMachineStrip(labels: machines.roster.tabMachines, offline: machines.roster.offlineIDs, filter: machines.filter)
                    .listRowInsets(EdgeInsets(top: AidenSpacing.xs, leading: 0, bottom: AidenSpacing.xs, trailing: 0))
                    .listRowSeparator(.hidden)
                    .listRowBackground(Color.clear)
            }
            if let notice = listNotice {
                AidenWorkspaceSaveNoticeRow(message: notice.message, onDismiss: notice.dismiss)
                    .listRowInsets(EdgeInsets(top: 0, leading: AidenSpacing.xl, bottom: 0, trailing: AidenSpacing.xl))
                    .listRowSeparator(.hidden)
                    .listRowBackground(Color.clear)
            }
            rows(.active)
            archived
        }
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
            ToolbarItem(placement: .primaryAction) {
                // The title is what shows when the bar folds this into its
                // overflow beside the detail.
                Button { isAdding = true } label: { Label("Add Workspace", systemImage: "plus") }
                    .accessibilityLabel("Add workspace")
            }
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
        .sheet(isPresented: $isAdding) { AidenAddWorkspaceSheet(coordinator: coordinator) }
        .alert(
            "Rename Workspace",
            isPresented: isAsking(.name),
            presenting: prompt.workspace
        ) { workspace in
            TextField("Workspace name", text: $renameText)
            Button("Cancel", role: .cancel) { prompt.handle(.forgetName(workspaceId: workspace.id)) }
            Button("Rename") {
                let trimmedName = renameText.trimmingCharacters(in: .whitespacesAndNewlines)
                prompt.handle(.sentName(renameText, workspaceId: workspace.id))
                // The new name shows at once and queues behind this phone's
                // other changes to the workspace; a refusal puts the old name
                // back with a notice, and the typed name stays for a retry.
                guard let context = ownerContext,
                      let save = coordinator.enqueueWorkspaceSave(workspace, name: trimmedName, on: context) else {
                    refuse(Self.refusal)
                    return
                }
                coordinator.haptics.play(.success, scope: hapticScope, dedupeKey: "workspace-rename:\(workspace.id):\(trimmedName)")
                Task {
                    if case .success = await save.value { prompt.handle(.forgetName(workspaceId: workspace.id)) }
                }
            }
            .disabled(
                renameText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                    || renameText.trimmingCharacters(in: .whitespacesAndNewlines) == workspace.name
                    || coordinator.connectionState != .connected
            )
        } message: { _ in
            Text("This updates the workspace name in Aiden Agent on your computer and paired clients. It does not rename the folder on disk.")
        }
        .alert(
            "Archive on This Device?",
            isPresented: isAsking(.firstArchive),
            presenting: prompt.workspace
        ) { workspace in
            Button("Cancel", role: .cancel) {}
            Button("Archive on This Device") {
                archiveStore.acknowledgeDeviceOnlyArchive()
                setArchived(true, workspace.id, on: coordinator.defaultInstanceId)
            }
        } message: { _ in
            Text("This hides the workspace and its chats only on this iPhone or iPad. It stays available in Aiden Agent on your computer and on other devices.")
        }
        .alert(
            "Remove from Aiden Agent?",
            isPresented: isAsking(.removal),
            presenting: prompt.workspace
        ) { workspace in
            Button("Cancel", role: .cancel) {}
            Button("Remove from Aiden Agent", role: .destructive) {
                // The row goes at once and the removal queues behind this
                // phone's other changes to the workspace; a refusal brings
                // the row back with a notice.
                guard let context = ownerContext,
                      let removal = coordinator.enqueueWorkspaceRemoval(workspace, on: context) else {
                    refuse(Self.refusal)
                    return
                }
                coordinator.haptics.play(.success, scope: hapticScope, dedupeKey: "workspace-remove:\(workspace.id):\(workspace.revision)")
                Task {
                    guard case .success = await removal.value else { return }
                    archiveStore.forget(workspaceID: workspace.id, instanceID: context.instanceId)
                }
            }
            .disabled(coordinator.connectionState != .connected)
        } message: { _ in
            Text("This unregisters the workspace from Aiden Agent and paired clients. Its folder, files, and chats stay on your computer, but its chats will no longer be listed. Delete the folder separately in your system file manager if you no longer need it.")
        }
    }

    /// A workspace on any machine: the default machine's can be changed from
    /// here, another's only opened, or unarchived on this device.
    @ViewBuilder
    private func machineRow(_ row: AidenMachineWorkspaceRow, scope: AidenWorkspacesListScope) -> some View {
        if row.id.instanceId == coordinator.defaultInstanceId {
            interactiveRow(row.workspace, isArchived: scope == .archived, scrollRow: AnyHashable(row.id))
        } else if scope == .archived {
            AidenWorkspaceInteractiveRow(
                coordinator: coordinator,
                workspace: row.workspace,
                isArchived: true,
                tabChrome: tabChrome,
                scrollRow: AnyHashable(row.id),
                onRename: nil,
                onToggleArchive: { setArchived(false, row.workspace.id, on: row.id.instanceId) },
                onRemove: nil
            )
        } else {
            AidenWorkspaceOpenRow(
                workspace: row.workspace,
                route: .workspace(row.id),
                tabChrome: tabChrome,
                scrollRow: AnyHashable(row.id)
            )
            .contextMenu { AidenDrawerPinButton(pin: AidenDrawerPin(kind: .workspace, id: row.id)) }
        }
    }

    private func interactiveRow(_ workspace: AidenWorkspace, isArchived: Bool, scrollRow: AnyHashable?) -> some View {
        AidenWorkspaceInteractiveRow(
            coordinator: coordinator,
            workspace: workspace,
            isArchived: isArchived,
            tabChrome: tabChrome,
            scrollRow: scrollRow,
            onRename: { requestRename(workspace) },
            onToggleArchive: { toggleArchive(workspace, isArchived: isArchived) },
            onRemove: workspace.isManagedWorktree || coordinator.workspaces.count <= 1
                ? nil
                : { prompt.handle(.ask(.removal, workspace)) }
        )
    }

    private func requestRename(_ workspace: AidenWorkspace) {
        renameText = prompt.startingName(for: workspace)
        prompt.handle(.ask(.name, workspace))
    }

    private func isAsking(_ question: AidenWorkspacePromptMachine.Question) -> Binding<Bool> {
        Binding(get: { prompt.isAsking(question) }, set: { if !$0 { prompt.handle(.closed) } })
    }

    private func toggleArchive(_ workspace: AidenWorkspace, isArchived: Bool) {
        if !isArchived, !archiveStore.hasAcknowledgedDeviceOnlyArchive {
            prompt.handle(.ask(.firstArchive, workspace))
        } else {
            setArchived(!isArchived, workspace.id, on: coordinator.defaultInstanceId)
        }
    }

    private func setArchived(_ archived: Bool, _ workspaceId: String, on instanceId: String?) {
        coordinator.haptics.play(.firm, scope: hapticScope)
        withAidenMotion(.change, reduceMotion: reduceMotion) {
            if archived {
                archiveStore.archive(workspaceID: workspaceId, instanceID: instanceId)
            } else {
                archiveStore.unarchive(workspaceID: workspaceId, instanceID: instanceId)
            }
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
                    AidenWorkspaceRow(workspace: workspace, trailing: "Unarchive")
                }
                .buttonStyle(AidenTextRowButtonStyle())
                .accessibilityHint("Unarchives this workspace on this device.")
                .aidenListRow()
            } else {
                AidenWorkspaceOpenRow(workspace: workspace, route: tabChrome.route(workspace), tabChrome: tabChrome, scrollRow: scrollRow)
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

/// A workspace as words: its name over its branch and how much has changed.
/// The glyph tells a folder, a worktree Aiden manages and no folder apart.
struct AidenWorkspaceRow: View {
    let workspace: AidenWorkspace
    /// What a tap does, where that isn't opening it.
    var trailing: LocalizedStringKey? = nil
    @Environment(\.aidenPalette) private var palette

    var body: some View {
        AidenTextRow(title: workspace.name, detail: AidenWorkspaceRowDetail.text(for: workspace)) {
            AidenRowGlyph(workspace.isManagedWorktree ? "hammer" : workspace.hasFolder ? "folder" : "folder.badge.questionmark")
        } trailing: {
            if let trailing {
                Text(trailing)
                    .aidenType(.footnote)
                    .foregroundStyle(palette.secondary)
            }
        }
    }
}

/// What kind of thing a canvas row is, in the quieter ink. It goes at the
/// largest text sizes, where the words need the width.
struct AidenRowGlyph: View {
    let symbol: String
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenUIFontSize) private var uiFontSize
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @ScaledMetric(relativeTo: .body) private var percent: CGFloat = 100

    init(_ symbol: String) { self.symbol = symbol }

    var body: some View {
        if AidenSettingsTokens.showsRowIcon(at: dynamicTypeSize) {
            Image(systemName: symbol)
                .aidenType(.rowTitle)
                .foregroundStyle(palette.secondary)
                .frame(width: AidenSettingsTokens.iconColumnWidth(uiFontSize: uiFontSize, percent: percent), alignment: .leading)
                .accessibilityHidden(true)
        }
    }
}

/// A workspace row that opens its page on the Workspaces tab. The tab is a
/// split view at every width, so the row goes through the tab's navigation
/// rather than a link that pushes on the stack it sits in. On a stack it reads
/// as a link; beside the page it opened it's highlighted.
private struct AidenWorkspaceOpenRow: View {
    let workspace: AidenWorkspace
    let route: AidenAppRoute
    let tabChrome: AidenWorkspacesTabChrome
    /// The row's identity in a list that keeps its place across a fold.
    var scrollRow: AnyHashable? = nil

    private var isSelected: Bool { tabChrome.selection == route }

    var body: some View {
        Button { tabChrome.onOpen(route) } label: {
            AidenWorkspaceRow(workspace: workspace)
                .aidenListScrollRow(scrollRow)
        }
        .buttonStyle(AidenTextRowButtonStyle())
        .aidenListRow(isSelected: tabChrome.besideList && isSelected)
        .accessibilityAddTraits(isSelected ? [.isSelected, .isButton] : .isButton)
    }
}
