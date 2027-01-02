import SwiftUI

/// A workspace's Git review: the branch as the title, the changed files, a
/// message and Commit. Push, Compare, branches and worktrees wait under More
/// so the page stays about the commit in front of the person.
struct AidenWorkspaceGitView: View {
    @Bindable var coordinator: AidenRemoteCoordinator
    let workspace: AidenWorkspace
    let target: AidenWorkspaceGitTarget
    @Environment(\.scenePhase) private var scenePhase
    @State private var sceneRefreshGate = AidenSceneRefreshGate(refreshOnFirstActivation: false)
    @State private var model: AidenWorkspaceGitModel
    @State private var commitMessage = ""
    @State private var scope: AidenGitCommitScope = .all
    @State private var isCommitting = false
    @State private var isConfirmingCommit = false
    @State private var isConfirmingPush = false
    @State private var compareBase = ""
    @State private var isShowingCompare = false
    @State private var isShowingComparison = false
    @State private var newBranch = ""
    @State private var isShowingNewBranch = false
    @State private var checkoutBranch: String?
    @State private var worktreeBranch = ""
    @State private var worktreeName = ""
    @State private var isShowingNewWorktree = false
    /// Opened from a run's Commit: the message field takes the caret once the
    /// first review lands and can be committed, never before it.
    let opensCommitWhenReady: Bool
    @State private var focusesMessage = false

    init(
        coordinator: AidenRemoteCoordinator,
        workspace: AidenWorkspace,
        context: AidenRemoteRequestContext,
        opensCommitWhenReady: Bool = false
    ) {
        self.coordinator = coordinator
        self.workspace = workspace
        self.opensCommitWhenReady = opensCommitWhenReady
        target = AidenWorkspaceGitTarget(coordinator: coordinator, context: context)
        _model = State(initialValue: AidenWorkspaceGitModel(haptics: coordinator.haptics))
    }

    private var files: [AidenGitFile] { model.review?.files ?? [] }
    private var isBusy: Bool { !target.isConnected || model.isLoading }

    /// The branch the workspace list already knows, so the title is there
    /// before the review arrives.
    private var branchTitle: String {
        model.review?.branch ?? workspace.branchName ?? workspace.git?.branch ?? String(localized: "Git")
    }

    /// Why Commit waits, what a commit leaves out, or what the last Git
    /// operation did, in that order.
    private var notice: String? {
        if let reason = model.commitUnavailableReason { return reason }
        if let left = scope.notice(for: files) { return left }
        return model.lastMessage
    }

    /// A review that never arrived says why on the page, with a retry, so
    /// its failure needs no alert as well.
    private var unavailableReason: String? {
        model.review == nil ? model.loadFailure : nil
    }

    var body: some View {
        confirmations
            .alert(
                "Git",
                isPresented: Binding(
                    get: { model.errorMessage != nil && unavailableReason == nil },
                    set: { if !$0 { model.errorMessage = nil } }
                )
            ) {
                Button("OK", role: .cancel) { model.errorMessage = nil }
            } message: {
                Text(model.errorMessage ?? "The Git operation failed.")
            }
    }

    private var review: some View {
        AidenGitReviewScreen(
            branch: branchTitle,
            files: files.map(AidenGitReviewFile.init),
            included: scope.includedIds(in: files),
            message: $commitMessage,
            isLoading: model.review == nil && model.loadFailure == nil,
            isCommitting: isCommitting,
            canCommitSnapshot: model.canCommitReviewedChanges && target.isConnected,
            hiddenChanges: model.hiddenChangeCount,
            unavailableReason: unavailableReason,
            onRetry: { Task { await refresh() } },
            notice: notice,
            onOpenFile: { file in openDiff(fileId: file.id, comparisonMode: false) },
            focusesMessage: focusesMessage,
            onCommit: { isConfirmingCommit = true }
        )
        .refreshable { await refresh() }
        .task {
            await refresh()
            if opensCommitWhenReady, model.canCommitReviewedChanges { focusesMessage = true }
        }
        .onAppear {
            model.setHapticsActive(true)
            if scenePhase == .background { _ = sceneRefreshGate.transition(to: .background) }
        }
        .onDisappear { model.setHapticsActive(false) }
        .onChange(of: scenePhase) { _, phase in
            if sceneRefreshGate.transition(to: phase) == .refresh {
                Task { await refresh() }
            }
        }
        .onChange(of: files) { _, files in scope = AidenGitCommitScope.resolved(scope, for: files) }
        .toolbar {
            ToolbarItem(placement: .primaryAction) { moreMenu }
        }
        .sheet(
            item: Binding(
                get: { isShowingComparison ? nil : model.selectedDiff },
                set: { if $0 == nil { model.dismissDiff() } }
            )
        ) { diff in diffSheet(diff) }
        .sheet(isPresented: $isShowingComparison) { comparisonSheet }
        // A comparison diff still on its way when Compare closes must not
        // open over the review as if it were a working-tree diff.
        .onChange(of: isShowingComparison) { _, isShowing in
            if !isShowing { model.dismissDiff() }
        }
    }

    private var moreMenu: some View {
        Menu {
            Section {
                Button("Push…", systemImage: "arrow.up.circle") { Task { await preparePush() } }
                Button("Compare…", systemImage: "arrow.left.arrow.right") {
                    if compareBase.isEmpty, let branches = model.branches?.branches {
                        compareBase = ["main", "master"].first { branches.contains($0) } ?? ""
                    }
                    isShowingCompare = true
                }
            }
            .disabled(isBusy)
            Section {
                if let branches = model.branches {
                    Menu("Switch Branch", systemImage: "arrow.triangle.branch") {
                        ForEach(branches.branches, id: \.self) { branch in
                            Button {
                                checkoutBranch = branch
                            } label: {
                                if branch == branches.current {
                                    Label(branch, systemImage: "checkmark")
                                } else {
                                    Text(verbatim: branch)
                                }
                            }
                            .disabled(branch == branches.current)
                        }
                    }
                }
                Button("New Branch…", systemImage: "plus") { isShowingNewBranch = true }
                Button("New Managed Worktree…", systemImage: "square.on.square") { isShowingNewWorktree = true }
            }
            .disabled(isBusy)
            if AidenGitCommitScope.hasStagedFiles(files) {
                Section("Commit") {
                    Picker("Commit", selection: $scope) {
                        ForEach(AidenGitCommitScope.allCases) { scope in
                            Text(scope.title).tag(scope)
                        }
                    }
                }
            }
            Section {
                Button("Refresh", systemImage: "arrow.clockwise") { Task { await refresh() } }
                    .disabled(isBusy)
                if model.canRetryPendingMutation {
                    Button("Retry Last Git Operation", systemImage: "arrow.counterclockwise") {
                        Task {
                            await withRemoteContext { client, context in
                                await model.retryPendingMutation(
                                    client: client,
                                    workspaceId: workspace.id,
                                    isCurrent: { coordinator.holds(context) }
                                )
                            }
                        }
                    }
                    .disabled(isBusy)
                }
            }
        } label: {
            Label("More", systemImage: "ellipsis")
        }
        .accessibilityIdentifier("git-more")
    }

    private var alerts: some View {
        review
            .alert("Compare Branch", isPresented: $isShowingCompare) {
                TextField("Base branch", text: $compareBase)
                Button("Compare") {
                    let base = compareBase.trimmingCharacters(in: .whitespacesAndNewlines)
                    Task {
                        await withRemoteContext { client, context in
                            await model.compare(
                                client: client,
                                workspaceId: workspace.id,
                                baseRef: base,
                                isCurrent: { coordinator.holds(context) }
                            )
                            guard coordinator.holds(context), model.errorMessage == nil else { return }
                            isShowingComparison = model.comparison != nil
                        }
                    }
                }
                Button("Cancel", role: .cancel) {}
            }
            .alert("New Branch", isPresented: $isShowingNewBranch) {
                TextField("Branch name", text: $newBranch)
                Button("Create and Check Out") {
                    let value = newBranch.trimmingCharacters(in: .whitespacesAndNewlines)
                    Task {
                        await withRemoteContext { client, context in
                            await model.createBranch(
                                client: client,
                                workspaceId: workspace.id,
                                name: value,
                                isCurrent: { coordinator.holds(context) }
                            )
                        }
                    }
                }
                Button("Cancel", role: .cancel) {}
            }
            .alert("New Managed Worktree", isPresented: $isShowingNewWorktree) {
                TextField("Branch", text: $worktreeBranch)
                TextField("Workspace name", text: $worktreeName)
                Button("Create") {
                    let branch = worktreeBranch.trimmingCharacters(in: .whitespacesAndNewlines)
                    let name = worktreeName.trimmingCharacters(in: .whitespacesAndNewlines)
                    Task {
                        await withRemoteContext { client, context in
                            await model.createWorktree(
                                client: client,
                                workspaceId: workspace.id,
                                branch: branch,
                                name: name,
                                isCurrent: { coordinator.holds(context) }
                            )
                            guard coordinator.holds(context) else { return }
                            await target.refreshWorkspaces()
                        }
                    }
                }
                Button("Cancel", role: .cancel) {}
            }
    }

    private var confirmations: some View {
        alerts
            .confirmationDialog(
                "Commit the reviewed snapshot?", isPresented: $isConfirmingCommit, titleVisibility: .visible
            ) {
                Button("Commit Changes") { Task { await commit() } }
                    .disabled(!model.canCommitReviewedChanges)
                Button("Cancel", role: .cancel) {}
            } message: {
                Text("Aiden Agent will create a Git commit from the exact reviewed snapshot.")
            }
            .confirmationDialog(
                "Check out \(checkoutBranch ?? "this branch")?",
                isPresented: Binding(
                    get: { checkoutBranch != nil },
                    set: { if !$0 { checkoutBranch = nil } }
                ), titleVisibility: .visible
            ) {
                Button("Check Out Branch") {
                    let branch = checkoutBranch
                    checkoutBranch = nil
                    Task {
                        guard let branch else { return }
                        await withRemoteContext { client, context in
                            await model.checkout(
                                client: client,
                                workspaceId: workspace.id,
                                branch: branch,
                                isCurrent: { coordinator.holds(context) }
                            )
                        }
                    }
                }
                Button("Cancel", role: .cancel) { checkoutBranch = nil }
            } message: {
                Text("Aiden Agent will switch the workspace to this branch.")
            }
            .confirmationDialog("Push the reviewed commit?", isPresented: $isConfirmingPush, titleVisibility: .visible)
        {
            Button("Push to \(model.pushCapability?.remote ?? "remote")") {
                Task {
                    await withRemoteContext { client, context in
                        await model.push(
                            client: client,
                            workspaceId: workspace.id,
                            isCurrent: { coordinator.holds(context) }
                        )
                    }
                }
            }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("Destination: \(model.pushCapability?.branch ?? "current branch"). Aiden never force-pushes.")
        }
    }

    private var comparisonSheet: some View {
        NavigationStack {
            Group {
                if let comparison = model.comparison {
                    AidenLargeTitlePage("\(comparison.base) → \(comparison.head)", titleDisplayMode: .inline) {
                        let reviewFiles = comparison.files.map(AidenGitReviewFile.init)
                        if let totals = AidenGitReviewScreen.totals(of: reviewFiles) {
                            AidenLineCounts(additions: totals.additions, deletions: totals.deletions)
                                .aidenType(.rowValue)
                                .padding(.horizontal, AidenSettingsTokens.rowHPadding)
                        }
                        AidenGroupedCard {
                            if reviewFiles.isEmpty {
                                AidenSettingsRow(
                                    icon: "checkmark.circle", title: "No differences", subtitle: "These branches match."
                                )
                            }
                            ForEach(reviewFiles) { file in
                                AidenGitFileRow(
                                    file: file, isIncluded: true,
                                    onOpen: {
                                        openDiff(fileId: file.id, comparisonMode: true)
                                    })
                            }
                        }
                    }
                }
            }
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { isShowingComparison = false }
                }
            }
            .sheet(
                item: Binding(
                    get: { isShowingComparison ? model.selectedDiff : nil },
                    set: { if $0 == nil { model.dismissDiff() } }
                )
            ) { diff in diffSheet(diff) }
        }
    }

    private func diffSheet(_ diff: AidenGitDiff) -> some View {
        NavigationStack {
            AidenGitDiffText(diff: diff)
                .navigationTitle(Text(verbatim: (diff.displayPath as NSString).lastPathComponent))
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .confirmationAction) {
                        Button("Done") { model.dismissDiff() }
                    }
                }
        }
        .presentationDragIndicator(.visible)
    }

    private func openDiff(fileId: String, comparisonMode: Bool) {
        let source = comparisonMode ? model.comparison?.files : model.review?.files
        guard let file = source?.first(where: { $0.id == fileId }) else { return }
        Task {
            await withRemoteContext { client, context in
                await model.diff(
                    client: client,
                    workspaceId: workspace.id,
                    file: file,
                    comparisonMode: comparisonMode,
                    isCurrent: { coordinator.holds(context) }
                )
            }
        }
    }

    private func commit() async {
        guard model.canCommitReviewedChanges, !isCommitting else { return }
        let message = commitMessage.trimmingCharacters(in: .whitespacesAndNewlines)
        let stagedOnly = AidenGitCommitScope.resolved(scope, for: files).stagedOnly
        isCommitting = true
        defer { isCommitting = false }
        await withRemoteContext { client, context in
            let committed = await model.commit(
                client: client,
                workspaceId: workspace.id,
                message: message,
                stagedOnly: stagedOnly,
                isCurrent: { coordinator.holds(context) }
            )
            // Clear only the message that was committed: a refresh that failed
            // afterwards doesn't undo the commit, and words typed while it ran
            // are a new message.
            guard coordinator.holds(context) else { return }
            if committed, commitMessage.trimmingCharacters(in: .whitespacesAndNewlines) == message {
                commitMessage = ""
            }
            // The workspace's uncommitted count drives the Git badge and a
            // chat's run-changes card.
            await target.refreshWorkspaces()
        }
    }

    private func preparePush() async {
        await withRemoteContext { client, context in
            await model.preparePush(
                client: client,
                workspaceId: workspace.id,
                isCurrent: { coordinator.holds(context) }
            )
            guard coordinator.holds(context) else { return }
            isConfirmingPush = model.pushCapability?.allowed == true
        }
    }

    private func refresh() async {
        await model.refresh(on: target, workspaceId: workspace.id)
    }

    /// Every Git call goes to the machine Settings opened under, never to
    /// whichever machine is selected now.
    private func withRemoteContext(
        _ operation: @MainActor (AidenRemoteClient, AidenRemoteRequestContext) async -> Void
    ) async {
        guard let client = target.client() else { return }
        await operation(client, target.context)
    }
}
