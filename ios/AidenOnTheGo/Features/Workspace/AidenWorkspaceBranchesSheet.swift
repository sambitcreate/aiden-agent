import SwiftUI

/// The workspace's branches: which one is checked out, another to switch to,
/// and a new branch or a new copy of the folder on one.
struct AidenWorkspaceBranchesSheet: View {
    let model: AidenWorkspaceGitModel
    let target: AidenWorkspaceGitTarget
    let workspace: AidenWorkspace

    private enum Step: Hashable { case newBranch, newWorktree }

    @Environment(\.dismiss) private var dismiss
    @Environment(\.aidenPalette) private var palette
    @State private var path: [Step] = []
    /// The branch the person is asked about before it is checked out.
    @State private var asked: String?
    @State private var isAsking = false
    @State private var checkingOut: String?

    private var canChange: Bool { target.isConnected && !model.isChanging && checkingOut == nil }

    var body: some View {
        NavigationStack(path: $path) {
            List {
                if let failure = model.errorMessage {
                    AidenRefusalText(failure)
                        .listRowInsets(EdgeInsets())
                        .listRowBackground(Color.clear)
                        .listRowSeparator(.hidden)
                }
                branches
                Section {
                    AidenSettingsRow(title: "New branch", accessory: .chevron) { path.append(.newBranch) }
                        .aidenCardListRow()
                    AidenSettingsRow(title: "New worktree", accessory: .chevron) { path.append(.newWorktree) }
                        .aidenCardListRow()
                } footer: {
                    AidenCardListNote("A worktree is a second copy of the folder, so two branches can be open at once.")
                }
                .disabled(!canChange)
            }
            .aidenCardList()
            .aidenAnimation(.change, value: model.branches)
            .aidenAnimation(.change, value: model.errorMessage)
            .navigationTitle("Branches")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button { dismiss() } label: { Label("Close", systemImage: "xmark") }
                }
            }
            .navigationDestination(for: Step.self) { step in
                switch step {
                case .newBranch:
                    AidenNewBranchPage(model: model, target: target, workspace: workspace) { dismiss() }
                case .newWorktree:
                    AidenNewWorktreePage(model: model, target: target, workspace: workspace) { dismiss() }
                }
            }
            .aidenConfirmCover(isPresented: isAsking, onDismiss: { isAsking = false }) {
                AidenConfirmCard(
                    title: "Check out \(asked ?? "")?",
                    message: "Aiden Agent will switch the workspace to this branch.",
                    confirmTitle: "Check Out Branch",
                    isDestructive: false,
                    onCancel: { isAsking = false },
                    onConfirm: {
                        isAsking = false
                        if let asked { Task { await checkout(asked) } }
                    }
                )
            }
        }
        .presentationDetents([.medium, .large])
        .presentationDragIndicator(.visible)
        // What the sheet said isn't said again by the page under it.
        .onDisappear { model.errorMessage = nil }
    }

    @ViewBuilder private var branches: some View {
        if let listed = model.branches {
            Section {
                ForEach(listed.branches, id: \.self) { branch in
                    row(branch, isCurrent: branch == listed.current)
                        .aidenCardListRow()
                }
            }
        } else if model.isLoading {
            Section {
                ForEach(0..<3, id: \.self) { index in
                    AidenSkeletonRow(showsIcon: false, titleWidth: [0.3, 0.55, 0.45][index], showsSubtitle: false)
                        .accessibilityHidden(index > 0)
                        .aidenCardListRow()
                }
            }
        } else {
            Section {
                AidenLoadFailureLine("Couldn't load the branches.") {
                    await model.refresh(on: target, workspaceId: workspace.id)
                }
                .listRowInsets(EdgeInsets())
                .listRowBackground(Color.clear)
                .listRowSeparator(.hidden)
            }
        }
    }

    private func row(_ branch: String, isCurrent: Bool) -> some View {
        Button {
            asked = branch
            isAsking = true
        } label: {
            HStack(spacing: AidenSpacing.m) {
                Text(verbatim: branch)
                    .aidenType(.rowTitle)
                    .foregroundStyle(palette.foreground)
                    .multilineTextAlignment(.leading)
                    .frame(maxWidth: .infinity, alignment: .leading)
                if checkingOut == branch {
                    ProgressView().controlSize(.small)
                } else if isCurrent {
                    Image(systemName: "checkmark")
                        .aidenType(.rowTitle)
                        .fontWeight(.semibold)
                        .foregroundStyle(palette.foreground)
                        .transition(.opacity)
                }
            }
            .padding(.horizontal, AidenSettingsTokens.rowHPadding)
            .padding(.vertical, AidenSettingsTokens.rowVPadding)
            .frame(minHeight: AidenSettingsTokens.rowMinHeight)
            .contentShape(Rectangle())
        }
        .buttonStyle(AidenSettingsRowButtonStyle())
        // The one checked out stays in full ink: it is the answer, not a
        // choice that is switched off.
        .allowsHitTesting(!isCurrent && canChange)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(isCurrent ? .isSelected : [])
        .accessibilityRemoveTraits(isCurrent ? .isButton : [])
        .accessibilityValue(checkingOut == branch ? Text("Checking out") : Text(""))
    }

    private func checkout(_ branch: String) async {
        guard canChange else { return }
        checkingOut = branch
        defer { checkingOut = nil }
        let done = await target.run { client, isCurrent in
            await model.checkout(client: client, workspaceId: workspace.id, branch: branch, isCurrent: isCurrent)
        }
        if done == true { dismiss() }
    }
}

private struct AidenNewBranchPage: View {
    let model: AidenWorkspaceGitModel
    let target: AidenWorkspaceGitTarget
    let workspace: AidenWorkspace
    let onDone: () -> Void

    @State private var name = ""
    @State private var isCreating = false
    @FocusState private var isNaming: Bool

    private var trimmed: String { name.trimmingCharacters(in: .whitespacesAndNewlines) }
    private var canCreate: Bool { !trimmed.isEmpty && !isCreating && target.isConnected && !model.isChanging }

    var body: some View {
        AidenLargeTitlePage("New branch") {
            AidenLabeledField("Name", error: model.errorMessage) {
                TextField("Branch name", text: $name)
                    .aidenGitNameField()
                    .focused($isNaming)
                    .submitLabel(.done)
                    .onSubmit { create() }
            }
            if let current = model.branches?.current {
                AidenCardListNote("It starts from \(current) and is checked out at once.")
                    .padding(.horizontal, AidenSettingsTokens.captionHPadding)
            }
        }
        .aidenBottomActionBar {
            AidenBusyButton("Create and Check Out", isBusy: isCreating, action: create)
                .disabled(!canCreate)
        }
        .onAppear { isNaming = true }
        .onDisappear { model.errorMessage = nil }
    }

    private func create() {
        guard canCreate else { return }
        isCreating = true
        Task {
            defer { isCreating = false }
            let done = await target.run { client, isCurrent in
                await model.createBranch(client: client, workspaceId: workspace.id, name: trimmed, isCurrent: isCurrent)
            }
            if done == true { onDone() }
        }
    }
}

private struct AidenNewWorktreePage: View {
    let model: AidenWorkspaceGitModel
    let target: AidenWorkspaceGitTarget
    let workspace: AidenWorkspace
    let onDone: () -> Void

    private enum Field { case branch, name }

    @State private var branch = ""
    @State private var name = ""
    @State private var isCreating = false
    @FocusState private var field: Field?

    private var trimmedBranch: String { branch.trimmingCharacters(in: .whitespacesAndNewlines) }
    private var trimmedName: String { name.trimmingCharacters(in: .whitespacesAndNewlines) }
    private var canCreate: Bool {
        !trimmedBranch.isEmpty && !trimmedName.isEmpty && !isCreating && target.isConnected && !model.isChanging
    }

    var body: some View {
        AidenLargeTitlePage("New worktree") {
            AidenLabeledField("Branch") {
                TextField("Branch", text: $branch)
                    .aidenGitNameField()
                    .focused($field, equals: .branch)
                    .submitLabel(.next)
                    .onSubmit { field = .name }
            }
            AidenLabeledField("Workspace name", error: model.errorMessage) {
                TextField("Workspace name", text: $name)
                    .focused($field, equals: .name)
                    .submitLabel(.done)
                    .onSubmit { create() }
            }
            AidenCardListNote("Aiden Agent makes the copy, keeps it as its own workspace and manages it.")
                .padding(.horizontal, AidenSettingsTokens.captionHPadding)
        }
        .aidenBottomActionBar {
            AidenBusyButton("Create", isBusy: isCreating, action: create)
                .disabled(!canCreate)
        }
        .onAppear { field = .branch }
        .onDisappear { model.errorMessage = nil }
    }

    private func create() {
        guard canCreate else { return }
        isCreating = true
        Task {
            defer { isCreating = false }
            let done = await target.run { client, isCurrent in
                await model.createWorktree(
                    client: client, workspaceId: workspace.id, branch: trimmedBranch, name: trimmedName, isCurrent: isCurrent
                )
            }
            guard done == true else { return }
            onDone()
            await target.refreshWorkspaces()
        }
    }
}

extension View {
    /// A branch name is typed as it is: no capitals and no corrections.
    func aidenGitNameField() -> some View {
        textInputAutocapitalization(.never)
            .autocorrectionDisabled()
    }

    /// A list of choices on white cards, for one too long to build whole.
    func aidenCardList() -> some View {
        modifier(AidenCardListModifier())
    }

    func aidenCardListRow() -> some View {
        modifier(AidenCardListRowModifier())
    }

    /// A notice among the cards, on the page itself.
    func aidenBareListRow() -> some View {
        listRowInsets(EdgeInsets())
            .listRowBackground(Color.clear)
            .listRowSeparator(.hidden)
    }
}

private struct AidenCardListModifier: ViewModifier {
    @Environment(\.aidenPalette) private var palette

    func body(content: Content) -> some View {
        content
            .listStyle(.insetGrouped)
            .listSectionSpacing(AidenSpacing.xxl)
            .contentMargins(.top, AidenSpacing.m, for: .scrollContent)
            .environment(\.defaultMinListRowHeight, AidenSettingsTokens.minimumHitSize)
            .scrollContentBackground(.hidden)
            .background(AidenSettingsTokens.pageBackground(palette).ignoresSafeArea())
    }
}

private struct AidenCardListRowModifier: ViewModifier {
    @Environment(\.aidenPalette) private var palette

    func body(content: Content) -> some View {
        content
            .listRowInsets(EdgeInsets())
            .listRowBackground(AidenSettingsTokens.cardFill(palette))
            .listRowSeparatorTint(AidenSettingsTokens.separator(palette))
            .alignmentGuide(.listRowSeparatorLeading) { _ in AidenSettingsTokens.rowHPadding }
            .alignmentGuide(.listRowSeparatorTrailing) { $0.width - AidenSettingsTokens.rowHPadding }
    }
}

/// A quiet line under a card.
struct AidenCardListNote: View {
    let text: LocalizedStringKey
    @Environment(\.aidenPalette) private var palette

    init(_ text: LocalizedStringKey) { self.text = text }

    var body: some View {
        Text(text)
            .aidenType(.footnote)
            .foregroundStyle(palette.secondary)
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading)
    }
}
