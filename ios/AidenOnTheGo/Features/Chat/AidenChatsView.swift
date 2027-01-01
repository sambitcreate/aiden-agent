import SwiftUI

/// A workspace's page: its name over the branch it is on, one card with its
/// files, Git and artifacts, and its chats as plain rows.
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
    @State private var openTool: AidenWorkspaceTool?
    @State private var renameChat: AidenChat?
    @State private var renameTitle = ""
    @State private var deleteChat: AidenChat?
    @State private var pendingDelete: AidenPendingChatDelete?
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
        _model = State(initialValue: AidenWorkspaceChatsModel(
            coordinator: coordinator,
            owner: owner,
            workspaceId: workspace.id,
            onChatUpdated: onChatUpdated,
            onChatRemoved: onChatRemoved
        ))
    }

    /// "feature/mobile on Studio Mac": the computer shows only with a choice of them.
    private var place: String? {
        AidenWorkspacePlace.text(
            branch: workspace.git?.branch ?? workspace.branchName,
            computer: coordinator.installationStore.installations.count > 1
                ? coordinator.hosts.connection(for: owner.instanceId)?.installation.name : nil
        )
    }

    var body: some View {
        AidenLargeTitlePage("\(workspace.name)", titleDisplayMode: .large) {
            if let place {
                Text(verbatim: place)
                    .aidenType(.control)
                    .foregroundStyle(palette.secondary)
                    .padding(.horizontal, AidenSettingsTokens.captionHPadding)
                    // Close under the title it belongs to.
                    .padding(.top, -AidenSpacing.m)
            }

            AidenGroupedCard(
                footer: workspace.hasFolder ? nil : "This workspace has no folder, so it has no files or Git."
            ) {
                toolRow(.files)
                toolRow(.git)
                toolRow(.artifacts)
            }

            VStack(alignment: .leading, spacing: AidenSpacing.xs) {
                AidenSectionCaption("Chats")
                chats
            }
        }
        .refreshable { await model.load() }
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
                    Label("New chat", systemImage: "square.and.pencil")
                }
                .disabled(!model.isConnected || model.isMutating)
            }
        }
        .alert("Rename Chat", isPresented: Binding(
            get: { renameChat != nil },
            set: { if !$0 { renameChat = nil } }
        )) {
            TextField("Chat title", text: $renameTitle)
            Button("Cancel", role: .cancel) { renameChat = nil }
            Button("Save") {
                guard let chat = renameChat else { return }
                renameChat = nil
                Task { await model.rename(chat, to: renameTitle) }
            }
        }
        .aidenDeleteChatConfirm(pending: Binding(
            get: { pendingDelete },
            set: { next in
                pendingDelete = next
                if next == nil { deleteChat = nil }
            }
        )) { target in
            let chat = deleteChat
            deleteChat = nil
            guard let chat, chat.id == target.id.objectId else { return }
            Task { await model.remove(chat) }
        }
        .onChange(of: deleteCandidateValidity) { _, isValid in
            if !isValid, pendingDelete != nil {
                pendingDelete = nil
                deleteChat = nil
            }
        }
        .alert("Aiden On The Go", isPresented: Binding(
            get: { model.presentedError != nil },
            set: { if !$0 { model.presentedError = nil } }
        )) {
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

    private func toolRow(_ tool: AidenWorkspaceTool) -> some View {
        let changes = tool == .git ? workspace.git?.uncommitted ?? 0 : 0
        return AidenSettingsRow(
            title: tool.title,
            accessory: changes > 0 ? .valueChevron("\(changes)") : .chevron
        ) { openTool = tool }
            .disabled(!tool.isAvailable(hasFolder: workspace.hasFolder))
            .accessibilityLabel(Text(tool.title))
            .accessibilityValue(changes > 0 ? Text("\(changes)") : Text(""))
            .accessibilityIdentifier(tool.rawValue)
    }

    @ViewBuilder private var chats: some View {
        Group {
            switch model.listing {
            case .loading:
                ForEach(0..<3, id: \.self) { index in
                    AidenSkeletonRow(showsIcon: false, titleWidth: [0.6, 0.45, 0.52][index], showsSubtitle: false)
                        // The skeleton's own padding is a card row's.
                        .padding(.horizontal, AidenSettingsTokens.captionHPadding - AidenSettingsTokens.rowHPadding)
                        .accessibilityHidden(index > 0)
                }
            case .failed:
                AidenLoadFailureLine("Couldn't load these chats.", reason: model.loadFailure) { await model.load() }
            case .empty:
                Text("No chats yet")
                    .aidenType(.control)
                    .foregroundStyle(palette.secondary)
                    .padding(.horizontal, AidenSettingsTokens.captionHPadding)
                    .frame(maxWidth: .infinity, minHeight: AidenSettingsTokens.minimumHitSize, alignment: .leading)
            case .chats:
                LazyVStack(alignment: .leading, spacing: 0) {
                    ForEach(model.chats) { chat in
                        AidenWorkspaceChatRow(chat: chat, state: rowStates[chat.id]) {
                            // Opened by the shell rather than a value link: a chat
                            // another tab holds leaves it first.
                            onOpenChat(chatID(chat.id))
                        }
                        .contextMenu {
                            Button { beginRename(chat) } label: { Label("Rename", systemImage: "pencil") }
                            Divider()
                            Button(role: .destructive) { beginDelete(chat) } label: { Label("Delete", systemImage: "trash") }
                                .disabled(!model.isConnected)
                        }
                        .transition(.opacity)
                    }
                }
            }
        }
        .aidenAnimation(.change, value: model.chats.map(\.id))
        .aidenAnimation(.fade, value: model.listing)
    }

    /// One of this workspace's chats, on its machine.
    private func chatID(_ chatId: String) -> AidenHostObjectID {
        AidenHostObjectID(instanceId: owner.instanceId, deviceId: owner.deviceId, objectId: chatId)
    }

    private var deleteCandidateValidity: Bool {
        guard let pending = pendingDelete else { return true }
        return model.isConnected && model.chats.contains { $0.id == pending.id.objectId }
    }

    private func beginDelete(_ chat: AidenChat) {
        deleteChat = chat
        pendingDelete = AidenPendingChatDelete(
            id: chatID(chat.id),
            title: chat.displayTitle,
            computerName: coordinator.hosts.connection(for: owner.instanceId)?.installation.name
                ?? String(localized: "this computer")
        )
    }

    private func beginRename(_ chat: AidenChat) {
        renameTitle = chat.displayTitle
        renameChat = chat
    }
}

/// The pages a workspace's card opens.
enum AidenWorkspaceTool: String, Hashable, Identifiable {
    case files, git, artifacts
    var id: String { rawValue }

    var title: LocalizedStringKey {
        switch self {
        case .files: "Files"
        case .git: "Git"
        case .artifacts: "Artifacts"
        }
    }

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

/// Where a workspace is, in one line.
enum AidenWorkspacePlace {
    /// "main on Studio Mac", or the one of them there is.
    static func text(branch: String?, computer: String?) -> String? {
        let branch = branch?.trimmingCharacters(in: .whitespacesAndNewlines)
        switch (branch?.isEmpty == false ? branch : nil, computer) {
        case (let branch?, let computer?): return String(localized: "\(branch) on \(computer)")
        case (let branch?, nil): return branch
        case (nil, let computer): return computer
        }
    }
}

/// A chat on the workspace page: its name, what it waits for or that it's
/// working, and when it last changed. Rename and Delete sit in the row's
/// context menu: the page scrolls as one stack, not a `List`, so rows have no
/// swipe actions.
private struct AidenWorkspaceChatRow: View {
    let chat: AidenChat
    let state: AidenChatRowState?
    let action: () -> Void

    var body: some View {
        TimelineView(.periodic(from: .now, by: 30)) { context in
            Button(action: action) {
                AidenTextRow(
                    title: chat.displayTitle,
                    status: AidenWorkspaceChatRowStates.status(for: state),
                    time: AidenRowTime.text(for: chat.updatedAt, now: context.date),
                    spokenTime: AidenRowTime.spoken(for: chat.updatedAt, now: context.date),
                    marks: chat.forkedFrom == nil ? [] : [.fork]
                )
            }
            .buttonStyle(AidenTextRowButtonStyle())
        }
        // The page's margin is wider than the row's own, so the words line up
        // with the heading over them.
        .padding(.horizontal, AidenSettingsTokens.captionHPadding - AidenSpacing.s)
    }
}
