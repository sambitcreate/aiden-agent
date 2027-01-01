import SwiftUI

/// Where a chat from the New chat sheet starts.
enum AidenNewChatDestination: Hashable {
    /// The machine's Chats home: global settings, a private folder per chat.
    case justChat
    case workspace(id: String)
    /// A reusable workspace the sheet names.
    case newWorkspace
    /// An isolated workspace Aiden can clean up later.
    case scratch
}

/// What the New chat sheet offers on a machine: Just chat when it lists a
/// Chats home, its most recently used workspaces, then a new or a scratch
/// workspace. The sheet's choice falls back to the default whenever the
/// machine stops offering it.
struct AidenNewChatChoices: Equatable {
    static let recentLimit = 3

    let home: AidenWorkspace?
    /// The listed workspaces, most recently used first, at most `recentLimit`
    /// of them plus the one picked from All workspaces.
    let recents: [AidenWorkspace]
    /// More workspaces are listed than the recents show.
    let hasMore: Bool
    let allWorkspaces: [AidenWorkspace]

    /// `listed` is everything the machine lists, for its Chats home;
    /// `existing` is what Existing Workspace offers (unarchived, no home).
    /// `pinned` stays among the recents however old it is, once picked.
    init(listed: [AidenWorkspace], existing: [AidenWorkspace], pinned: String? = nil) {
        home = AidenNoWorkspace.home(in: listed)
        let sorted = existing.sorted {
            $0.updatedAt != $1.updatedAt ? $0.updatedAt > $1.updatedAt : $0.id < $1.id
        }
        var recents = Array(sorted.prefix(Self.recentLimit))
        if let pinned, !recents.contains(where: { $0.id == pinned }),
           let picked = sorted.first(where: { $0.id == pinned }) {
            recents.append(picked)
        }
        self.recents = recents
        hasMore = sorted.count > Self.recentLimit
        allWorkspaces = sorted
    }

    var destinations: [AidenNewChatDestination] {
        (home == nil ? [] : [.justChat]) + recents.map { .workspace(id: $0.id) } + [.newWorkspace, .scratch]
    }

    /// Just chat when the machine has a Chats home, else its latest workspace,
    /// else a scratch workspace.
    var defaultDestination: AidenNewChatDestination {
        if home != nil { return .justChat }
        if let first = recents.first { return .workspace(id: first.id) }
        return .scratch
    }

    /// Where a workspace chat starts: the latest workspace, else a new one.
    var workspaceDestination: AidenNewChatDestination {
        recents.first.map { .workspace(id: $0.id) } ?? .newWorkspace
    }

    func resolving(_ selection: AidenNewChatDestination?) -> AidenNewChatDestination {
        guard let selection, destinations.contains(selection) else { return defaultDestination }
        return selection
    }

    /// The permission the chat runs with: the workspace's own, or for a new
    /// one, what the sheet will give it.
    func permission(
        for destination: AidenNewChatDestination,
        newWorkspacePermission: AidenWorkspacePermission
    ) -> AidenWorkspacePermission? {
        switch destination {
        case .justChat: home?.permission
        case .workspace(let id): allWorkspaces.first { $0.id == id }?.permission
        case .newWorkspace, .scratch: newWorkspacePermission
        }
    }

    /// Only a workspace the sheet makes takes the sheet's permission.
    static func setsPermission(_ destination: AidenNewChatDestination) -> Bool {
        destination == .newWorkspace || destination == .scratch
    }

    func canStart(_ destination: AidenNewChatDestination, workspaceName: String) -> Bool {
        guard destinations.contains(destination) else { return false }
        if destination == .newWorkspace {
            return !workspaceName.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        }
        return true
    }
}

extension AidenWorkspacePermission {
    /// The permission chip's words.
    var chipTitle: String {
        switch self {
        case .full: String(localized: "Full access")
        case .ask: String(localized: "Ask first")
        case .none: String(localized: "No access")
        }
    }
}

/// The compose button's sheet: which computer, where the chat runs, the
/// agent and permission it starts with, and Start chat.
struct AidenNewChatSheet: View {
    let flow: AidenNewWorkChatFlow
    /// Opens on a workspace instead of Just chat (the dock's New workspace chat).
    var startsInWorkspace = false

    @Environment(\.aidenPalette) private var palette
    @Environment(\.dismiss) private var dismiss
    @Environment(\.aidenUIFontSize) private var uiFontSize
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @ScaledMetric(relativeTo: .body) private var iconPercent: CGFloat = 100
    @State private var selection: AidenNewChatDestination?
    @State private var pinnedWorkspace: String?
    @State private var workspaceName = ""
    @State private var newWorkspacePermission = AidenNewWorkChatFlow.storedDefaultPermission
    @State private var agentLabel: String?
    @State private var isLoadingAgent = false
    @State private var isShowingAllWorkspaces = false
    @FocusState private var isNameFocused: Bool
    @State private var listHeight: CGFloat = 0
    @State private var barHeight: CGFloat = 0
    @State private var detent: PresentationDetent = .medium

    /// The navigation bar and grabber above the list, taller with the title
    /// at larger text sizes.
    @ScaledMetric(relativeTo: .headline) private var chromeHeight: CGFloat = 72

    private var choices: AidenNewChatChoices { flow.newChatChoices(keeping: pinnedWorkspace) }

    var body: some View {
        let choices = choices
        let chosen = choices.resolving(selection)
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: AidenSpacing.l) {
                    AidenNewWorkMachinePicker(picker: flow.picker)
                        .padding(.horizontal, AidenSettingsTokens.captionHPadding)
                    destinationCard(choices, chosen: chosen)
                }
                .padding(.horizontal, AidenSpacing.l)
                .padding(.top, AidenSpacing.s)
                .padding(.bottom, AidenSpacing.m)
                .frame(maxWidth: AidenSettingsTokens.readableWidth)
                .frame(maxWidth: .infinity)
                // The sheet follows the list as it is now. A choice that folds
                // the name field away lowers the sheet's top edge; Start chat
                // and the rows under the field stay where they are.
                .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { listHeight = $0 }
            }
            .scrollDismissesKeyboard(.interactively)
            .scrollBounceBehavior(.basedOnSize)
            .background(AidenSettingsTokens.pageBackground(palette).ignoresSafeArea())
            .navigationTitle("New chat")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                        .accessibilityIdentifier("newchat.cancel")
                }
            }
            // The agent and permission sit with Start chat, so they show at
            // either height of the sheet. A list too tall for the sheet (the
            // largest text sizes, or the keyboard up) fades into the bar's
            // page background instead of showing through the chips.
            .safeAreaBar(edge: .bottom, spacing: 0) {
                VStack(alignment: .leading, spacing: AidenSpacing.s) {
                    summaryChips(choices, chosen: chosen)
                    Button("Start chat") { start(chosen) }
                        .buttonStyle(AidenCapsuleButtonStyle(kind: .primary, fullWidth: true))
                        .disabled(!flow.canStart || !choices.canStart(chosen, workspaceName: workspaceName))
                        .accessibilityIdentifier("newchat.start")
                }
                .padding(.horizontal, AidenSpacing.l)
                .padding(.vertical, AidenSpacing.s)
                .frame(maxWidth: AidenSettingsTokens.readableWidth)
                .frame(maxWidth: .infinity)
                .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { barHeight = $0 }
                .background { barBackground }
            }
            .navigationDestination(isPresented: $isShowingAllWorkspaces) {
                allWorkspacesList(choices, chosen: chosen)
            }
        }
        .presentationDetents(detents, selection: $detent)
        .presentationDragIndicator(.visible)
        .onChange(of: fittedHeight) { _, new in
            // The sheet keeps fitting its choices as they change, unless the
            // person pulled it up to full height.
            if let new, detent != .large { detent = .height(new) }
        }
        .task(id: flow.picker.target?.instanceId) { await loadAgent() }
        .onAppear {
            if startsInWorkspace, selection == nil { choose(choices.workspaceDestination) }
        }
    }

    /// Every choice, the chips and Start chat in one detent, as tall as they
    /// are: the whole card shows without scrolling wherever it fits.
    private var fittedHeight: CGFloat? {
        listHeight > 0 && barHeight > 0 ? (listHeight + barHeight + chromeHeight).rounded(.up) : nil
    }

    /// The page colour behind the chips and Start chat, with a short fade
    /// above it so scrolled rows soften into it rather than stop at an edge.
    private var barBackground: some View {
        let page = AidenSettingsTokens.pageBackground(palette)
        return page
            .ignoresSafeArea(edges: .bottom)
            .overlay(alignment: .top) {
                LinearGradient(colors: [page.opacity(0), page], startPoint: .top, endPoint: .bottom)
                    .frame(height: AidenSpacing.l)
                    .offset(y: -AidenSpacing.l)
            }
            .accessibilityHidden(true)
    }

    private var detents: Set<PresentationDetent> {
        guard let fittedHeight else { return [.medium, .large] }
        return [.height(fittedHeight), .large]
    }

    private func destinationCard(_ choices: AidenNewChatChoices, chosen: AidenNewChatDestination) -> some View {
        AidenGroupedCard {
            if choices.home != nil {
                AidenRadioListRow(icon: "bubble.left", title: "Just chat", isSelected: chosen == .justChat) {
                    choose(.justChat)
                }
                .accessibilityHint("Uses your global settings. Aiden keeps a private folder for this chat.")
                .accessibilityIdentifier("newchat.choice.justChat")
            }
            ForEach(choices.recents) { workspace in
                AidenRadioListRow(
                    icon: "folder",
                    title: "\(workspace.name)",
                    isSelected: chosen == .workspace(id: workspace.id)
                ) {
                    choose(.workspace(id: workspace.id))
                }
                .accessibilityIdentifier("newchat.choice.workspace.\(workspace.id)")
            }
            if choices.hasMore {
                AidenSettingsRow(icon: "ellipsis", title: "All workspaces", accessory: .chevron) {
                    isShowingAllWorkspaces = true
                }
                .accessibilityIdentifier("newchat.allWorkspaces")
            }
            AidenRadioListRow(icon: "folder.badge.plus", title: "New workspace", isSelected: chosen == .newWorkspace) {
                choose(.newWorkspace)
                isNameFocused = true
            }
            .accessibilityHint("Creates a reusable workspace for ongoing work.")
            .accessibilityIdentifier("newchat.choice.newWorkspace")
            if chosen == .newWorkspace {
                // The name lines up with the titles above it.
                let titleInset = AidenSettingsTokens.separatorInset(
                    iconColumn: AidenSettingsTokens.showsRowIcon(at: dynamicTypeSize)
                        ? AidenSettingsTokens.iconColumnWidth(uiFontSize: uiFontSize, percent: iconPercent)
                        : nil
                )
                TextField("Workspace name", text: $workspaceName)
                    .textFieldStyle(.plain)
                    .aidenType(.rowTitle)
                    .foregroundStyle(palette.foreground)
                    .focused($isNameFocused)
                    .submitLabel(.go)
                    .onSubmit { start(chosen) }
                    .padding(.leading, titleInset)
                    .padding(.trailing, AidenSettingsTokens.rowHPadding)
                    .frame(minHeight: AidenSettingsTokens.rowMinHeight)
                    .aidenSeparatorInset(titleInset)
                    .accessibilityIdentifier("newchat.workspaceName")
            }
            AidenRadioListRow(icon: "square.stack", title: "Scratch", isSelected: chosen == .scratch) {
                choose(.scratch)
            }
            .accessibilityHint("Uses an isolated workspace Aiden can clean up later.")
            .accessibilityIdentifier("newchat.choice.scratch")
        }
    }

    @ViewBuilder
    private func summaryChips(_ choices: AidenNewChatChoices, chosen: AidenNewChatDestination) -> some View {
        let permission = choices.permission(for: chosen, newWorkspacePermission: newWorkspacePermission)
        let showsAgent = isLoadingAgent || agentLabel != nil
        if showsAgent || permission != nil {
            AidenSummaryChipRow {
                if isLoadingAgent {
                    // The stop's shape while the computer answers.
                    AidenSummaryChip(symbol: "ellipsis", title: "Balanced")
                        .redacted(reason: .placeholder)
                        .accessibilityLabel("Loading the agent")
                } else if let agentLabel {
                    AidenSummaryChip(symbol: "ellipsis", title: "\(agentLabel)")
                        .accessibilityLabel("Agent, \(agentLabel)")
                        .accessibilityHint("The chat starts here. Change it in the chat.")
                        .accessibilityIdentifier("newchat.agent")
                }
                if let permission {
                    if AidenNewChatChoices.setsPermission(chosen) {
                        Menu {
                            Picker("Permission", selection: $newWorkspacePermission) {
                                ForEach(AidenWorkspacePermission.allCases, id: \.self) { option in
                                    Text(option.title).tag(option)
                                }
                            }
                        } label: {
                            AidenSummaryChip(symbol: "shield", title: "\(permission.chipTitle)", showsChoices: true)
                        }
                        .accessibilityLabel("Permission")
                        .accessibilityValue(permission.title)
                        .accessibilityHint("Chooses what Aiden may do in the new workspace.")
                        .accessibilityIdentifier("newchat.permission")
                    } else {
                        AidenSummaryChip(symbol: "shield", title: "\(permission.chipTitle)")
                            .accessibilityLabel("Permission, \(permission.title)")
                            .accessibilityHint("Set by the workspace. Change it in its settings.")
                            .accessibilityIdentifier("newchat.permission")
                    }
                }
            }
            .padding(.horizontal, AidenSpacing.xs)
        }
    }

    private func allWorkspacesList(_ choices: AidenNewChatChoices, chosen: AidenNewChatDestination) -> some View {
        ScrollView {
            AidenGroupedCard {
                ForEach(choices.allWorkspaces) { workspace in
                    AidenRadioListRow(
                        icon: "folder",
                        title: "\(workspace.name)",
                        isSelected: chosen == .workspace(id: workspace.id)
                    ) {
                        pinnedWorkspace = workspace.id
                        choose(.workspace(id: workspace.id))
                        isShowingAllWorkspaces = false
                    }
                    .accessibilityIdentifier("newchat.all.workspace.\(workspace.id)")
                }
            }
            .padding(.horizontal, AidenSpacing.l)
            .padding(.top, AidenSpacing.s)
            .frame(maxWidth: AidenSettingsTokens.readableWidth)
            .frame(maxWidth: .infinity)
        }
        .background(AidenSettingsTokens.pageBackground(palette).ignoresSafeArea())
        .navigationTitle("Choose workspace")
        .navigationBarTitleDisplayMode(.inline)
    }

    private func choose(_ destination: AidenNewChatDestination) {
        selection = destination
        if destination != .newWorkspace { isNameFocused = false }
    }

    private func start(_ destination: AidenNewChatDestination) {
        guard flow.canStart, choices.canStart(destination, workspaceName: workspaceName) else { return }
        let name = workspaceName
        let permission = AidenNewChatChoices.setsPermission(destination) ? newWorkspacePermission : nil
        dismiss()
        Task { @MainActor in
            await Task.yield()
            await flow.start(destination, workspaceName: name, permission: permission)
        }
    }

    /// The agent the chat starts on, for this computer. Another computer's
    /// answer never lands here: the task restarts, and the old one is dropped.
    private func loadAgent() async {
        agentLabel = nil
        guard let target = flow.picker.target, flow.offersAgentSlider(on: target) else {
            isLoadingAgent = false
            return
        }
        isLoadingAgent = true
        let label = await flow.agentStopLabel(on: target)
        guard !Task.isCancelled, flow.picker.target?.instanceId == target.instanceId else { return }
        agentLabel = label
        isLoadingAgent = false
    }
}
