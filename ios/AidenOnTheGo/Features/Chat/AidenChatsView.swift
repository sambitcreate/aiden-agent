import SwiftUI

/// A workspace's page: its name over the branch it is on, the Files, Git and
/// Artifacts tiles, the one access switch, and the workspace's chats with the
/// ones that are running marked.
struct AidenWorkspaceChatsView: View {
    @Bindable var coordinator: AidenRemoteCoordinator
    @Environment(\.aidenPalette) private var palette
    let workspace: AidenWorkspace
    /// The workspace's machine, whose chats these are.
    let owner: AidenRemoteRequestContext
    /// What each chat is doing, by chat id, from the Inbox. A chat left out is idle.
    let rowStates: [String: AidenChatRowState]
    let onChatUpdated: @MainActor (AidenChat) -> Void
    let onChatRemoved: @MainActor (String) -> Void
    /// Opens a chat this page just made, over the workspace. A row opens
    /// its chat as a route on the stack, the same way.
    let onOpenChat: @MainActor (AidenHostObjectID) -> Void
    @State private var model: AidenWorkspaceChatsModel
    @State private var access: AidenWorkspaceAccessModel
    @State private var openTool: AidenWorkspaceTool?
    @State private var renameChat: AidenChat?
    @State private var renameTitle = ""
    @State private var deleteChat: AidenChat?
    @State private var hapticScope = UUID()
    /// Set once the page has been on screen, so coming back to it reads the
    /// chats again: a chat opened from here may have been renamed or forked.
    @State private var hasAppeared = false

    init(
        coordinator: AidenRemoteCoordinator,
        workspace: AidenWorkspace,
        owner: AidenRemoteRequestContext,
        rowStates: [String: AidenChatRowState] = [:],
        onChatUpdated: @escaping @MainActor (AidenChat) -> Void = { _ in },
        onChatRemoved: @escaping @MainActor (String) -> Void = { _ in },
        onOpenChat: @escaping @MainActor (AidenHostObjectID) -> Void
    ) {
        self.coordinator = coordinator
        self.workspace = workspace
        self.owner = owner
        self.rowStates = rowStates
        self.onChatUpdated = onChatUpdated
        self.onChatRemoved = onChatRemoved
        self.onOpenChat = onOpenChat
        _model = State(
            initialValue: AidenWorkspaceChatsModel(
                coordinator: coordinator,
                owner: owner,
                workspaceId: workspace.id,
                onChatUpdated: onChatUpdated,
                onChatRemoved: onChatRemoved
            ))
        _access = State(initialValue: AidenWorkspaceAccessModel(saved: workspace.permission))
    }

    private var branch: String? {
        workspace.git?.branch ?? workspace.branchName
    }

    var body: some View {
        AidenLargeTitlePage("\(workspace.name)", subtitle: branch.map { "\($0)" }) {
            VStack(alignment: .leading, spacing: AidenSpacing.s) {
                AidenBotActionTiles(tiles)
                if !workspace.hasFolder {
                    Text("This workspace has no folder, so it has no files or Git.")
                        .aidenType(.footnote)
                        .foregroundStyle(palette.secondary)
                        .padding(.horizontal, AidenSettingsTokens.rowHPadding)
                }
            }

            AidenWorkspaceAccessSection(access: access, isEnabled: canChangeAccess) { permission in
                await save(permission)
            }

            AidenSettingsSection("Chats") {
                chatRows
            }
        }
        .refreshable { await model.load() }
        .onChange(of: workspace.permission) { _, permission in access.adopt(permission) }
        // An owned workspace's chats don't follow the selection.
        .task(id: owner.instanceId) { await model.load() }
        .navigationDestination(item: $openTool) { tool in
            switch tool {
            case .files:
                AidenWorkspaceFilesView(coordinator: coordinator, workspace: workspace, owner: owner)
            case .git:
                AidenWorkspaceGitView(coordinator: coordinator, workspace: workspace, context: owner)
            case .artifacts:
                AidenWorkspaceArtifactsView(coordinator: coordinator, workspace: workspace, owner: owner)
            }
        }
        .toolbar {
            ToolbarItem(placement: .primaryAction) {
                Button {
                    Task {
                        guard let created = await model.create() else { return }
                        onOpenChat(chatID(created.id))
                    }
                } label: {
                    Image(systemName: "square.and.pencil")
                }
                .disabled(!model.isConnected || model.isMutating)
                .accessibilityLabel("New chat")
            }
        }
        .alert(
            "Rename Chat",
            isPresented: Binding(
                get: { renameChat != nil },
                set: { if !$0 { renameChat = nil } }
            )
        ) {
            TextField("Chat title", text: $renameTitle)
            Button("Cancel", role: .cancel) { renameChat = nil }
            Button("Save") {
                guard let chat = renameChat else { return }
                renameChat = nil
                Task { await model.rename(chat, to: renameTitle) }
            }
        }
        .confirmationDialog(
            "Delete this chat?",
            isPresented: Binding(
                get: { deleteChat != nil },
                set: { if !$0 { deleteChat = nil } }
            ), titleVisibility: .visible
        ) {
            Button("Delete Chat", role: .destructive) {
                guard let chat = deleteChat else { return }
                deleteChat = nil
                Task { await model.remove(chat) }
            }
            Button("Cancel", role: .cancel) { deleteChat = nil }
        } message: {
            Text("This permanently removes the chat from Aiden Agent.")
        }
        .alert(
            "Aiden On The Go",
            isPresented: Binding(
                get: { model.presentedError != nil },
                set: { if !$0 { model.presentedError = nil } }
            )
        ) {
            Button("OK", role: .cancel) { model.presentedError = nil }
        } message: {
            Text(model.presentedError ?? "The operation could not be completed.")
        }
        .onAppear {
            model.setHapticsActive(true)
            coordinator.haptics.activate(scope: hapticScope)
            if hasAppeared { Task { await model.load() } }
            hasAppeared = true
        }
        .onDisappear {
            model.setHapticsActive(false)
            coordinator.haptics.deactivate(scope: hapticScope)
        }
    }

    private var tiles: [AidenBotActionTile] {
        [
            AidenBotActionTile(
                id: "files", symbol: "folder", title: "Files",
                isEnabled: AidenWorkspaceTool.files.isAvailable(hasFolder: workspace.hasFolder)
            ) { openTool = .files },
            AidenBotActionTile(
                id: "git", symbol: "arrow.triangle.branch", title: "Git",
                badge: workspace.git?.uncommitted.flatMap { $0 > 0 ? "\($0)" : nil },
                isEnabled: AidenWorkspaceTool.git.isAvailable(hasFolder: workspace.hasFolder)
            ) { openTool = .git },
            AidenBotActionTile(
                id: "artifacts", symbol: "square.on.square", title: "Artifacts",
                isEnabled: AidenWorkspaceTool.artifacts.isAvailable(hasFolder: workspace.hasFolder)
            ) { openTool = .artifacts },
        ]
    }

    private var canChangeAccess: Bool {
        coordinator.holds(owner) && !coordinator.isMutating
    }

    @ViewBuilder private var chatRows: some View {
        if model.chats.isEmpty, model.isLoading || !model.hasLoaded {
            ForEach(0..<3, id: \.self) { index in
                AidenSkeletonRow(titleWidth: [0.6, 0.45, 0.52][index], showsSubtitle: false)
            }
        } else if model.chats.isEmpty {
            AidenSettingsRow(
                icon: "bubble.left.and.bubble.right",
                title: "No chats yet",
                subtitle: "Start a chat in this workspace to control Aiden Agent."
            )
        } else {
            ForEach(model.chats) { chat in
                AidenWorkspaceChatRow(chat: chat, state: rowStates[chat.id]) {
                    // Opened by the shell rather than a value link: a chat
                    // another tab holds leaves it first.
                    onOpenChat(chatID(chat.id))
                }
                .contextMenu {
                    Button {
                        beginRename(chat)
                    } label: {
                        Label("Rename", systemImage: "pencil")
                    }
                    Button(role: .destructive) {
                        deleteChat = chat
                    } label: {
                        Label("Delete", systemImage: "trash")
                    }
                }
            }
        }
    }

    /// Saves a confirmed access change on the workspace's own machine, behind
    /// this phone's other changes to the workspace.
    private func save(_ permission: AidenWorkspacePermission) async -> Bool {
        let outcome = await coordinator.updateWorkspaceOutcome(workspace, permission: permission, on: owner)
        if case .success = outcome {
            coordinator.haptics.play(
                .success,
                scope: hapticScope,
                dedupeKey: "workspace-access:\(workspace.id):\(workspace.revision)"
            )
            return true
        }
        // A refusal already played its error and left a notice on the
        // workspace from the owner's save queue, so nothing more here.
        return false
    }

    /// One of this workspace's chats, on its machine.
    private func chatID(_ chatId: String) -> AidenHostObjectID {
        AidenHostObjectID(instanceId: owner.instanceId, deviceId: owner.deviceId, objectId: chatId)
    }

    private func beginRename(_ chat: AidenChat) {
        renameTitle = chat.displayTitle
        renameChat = chat
    }
}

/// The pages a workspace's tiles open.
enum AidenWorkspaceTool: String, Hashable, Identifiable {
    case files, git, artifacts
    var id: String { rawValue }

    /// Files and Git read the workspace's folder. Artifacts are saved pages
    /// the Mac serves by workspace, so a workspace without a folder still
    /// has them (its own page still checks host and access).
    func isAvailable(hasFolder: Bool) -> Bool {
        switch self {
        case .files, .git: hasFolder
        case .artifacts: true
        }
    }
}

/// A chat on the workspace page: the working spinner (the kit's working mark,
/// as in the Inbox) while it runs, a soft "Needs you" chip while it waits on
/// the person, else how long ago it changed. Rename and Delete sit in the
/// row's context menu: the page scrolls as one card stack, not a `List`, so
/// rows have no swipe actions.
private struct AidenWorkspaceChatRow: View {
    let chat: AidenChat
    let state: AidenChatRowState?
    let action: () -> Void

    @Environment(\.aidenPalette) private var palette

    var body: some View {
        let isFork = chat.forkedFrom != nil
        // A forked chat keeps the fork glyph the old list's title carried.
        AidenSettingsRow(
            icon: isFork ? "arrow.triangle.branch" : "bubble.left", title: "\(chat.displayTitle)", action: action
        ) {
            switch AidenWorkspaceChatRowStates.mark(for: state) {
            case .working:
                AidenListRowMark(mark: .working)
            case .needsYou:
                AidenStatusChip("Needs you", tone: .warning)
            case .time:
                TimelineView(.periodic(from: .now, by: 30)) { context in
                    Text(AidenInboxDuration.text(since: chat.updatedAt, now: context.date))
                        .aidenType(.footnote)
                        .monospacedDigit()
                        .foregroundStyle(palette.secondary)
                }
            }
        }
        .accessibilityLabel(isFork ? Text("Fork, \(chat.displayTitle)") : Text(verbatim: chat.displayTitle))
        .accessibilityValue(Text(state.map { $0 == .idle ? "" : $0.accessibilityLabel } ?? ""))
    }
}

/// The access switch and what the chosen access lets Aiden do.
private struct AidenWorkspaceAccessSection: View {
    let access: AidenWorkspaceAccessModel
    let isEnabled: Bool
    let save: (AidenWorkspacePermission) async -> Bool

    @Environment(\.aidenPalette) private var palette

    var body: some View {
        VStack(alignment: .leading, spacing: AidenSpacing.s) {
            AidenSectionCaption("Access")
            AidenPillSegmentedControl(
                selection: Binding(get: { access.displayed }, set: { access.request($0) }),
                options: AidenWorkspaceAccessModel.options,
                accessibilityLabel: "Access"
            ) { "\($0.shortTitle)" }
            .disabled(!isEnabled || access.isSaving)
            Text(access.displayed.detail)
                .aidenType(.footnote)
                .foregroundStyle(palette.secondary)
                .padding(.horizontal, AidenSettingsTokens.rowHPadding)
                .fixedSize(horizontal: false, vertical: true)
                .contentTransition(.opacity)
        }
        .confirmationDialog(
            access.pending.map { "Change access to \($0.title)?" } ?? "",
            isPresented: Binding(get: { access.pending != nil }, set: { if !$0 { access.cancel() } }),
            titleVisibility: .visible,
            presenting: access.pending
        ) { permission in
            Button("Change to \(permission.title)") {
                Task { await access.confirm(permission, update: save) }
            }
            Button("Cancel", role: .cancel) { access.cancel() }
        } message: { permission in
            Text(permission.detail)
        }
    }
}
