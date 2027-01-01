import SwiftUI

/// A workspace's Git review: the branch, the files a commit takes, a message
/// and Commit, and under them what comes after one.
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
    /// The push the person is asked about, kept while its card fades out.
    @State private var askedPush: AidenGitPushCapability?
    @State private var isConfirmingPush = false
    @State private var isPreparingPush = false
    @State private var openingFile: String?
    @State private var sheet: Sheet?
    /// Opened from a run's Commit: the message field takes the caret once the
    /// first review lands and can be committed, never before it.
    let opensCommitWhenReady: Bool
    @State private var focusesMessage = false

    private enum Sheet: Identifiable {
        case branches, compare
        var id: Self { self }
    }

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
    private var canAct: Bool { target.isConnected && !model.isChanging }

    /// The branch the workspace list already knows, so it is there before the
    /// review arrives.
    private var branch: String {
        model.review?.branch ?? workspace.branchName ?? workspace.git?.branch ?? "…"
    }

    private var computerName: String {
        coordinator.hosts.connection(for: target.context.instanceId)?.installation.name ?? String(localized: "your computer")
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
            // An open sheet says its own failures.
            .alert("Git", isPresented: Binding(
                get: { model.errorMessage != nil && unavailableReason == nil && sheet == nil },
                set: { if !$0 { model.errorMessage = nil } }
            )) {
                Button("OK", role: .cancel) { model.errorMessage = nil }
            } message: { Text(model.errorMessage ?? "The Git operation failed.") }
    }

    private var review: some View {
        AidenGitReviewScreen(
            branch: branch,
            files: files.map(AidenGitReviewFile.init),
            included: scope.includedIds(in: files),
            message: $commitMessage,
            isLoading: model.review == nil && model.loadFailure == nil,
            isCommitting: isCommitting,
            canCommitSnapshot: model.canCommitReviewedChanges && target.isConnected,
            hiddenChanges: model.hiddenChangeCount,
            unavailableReason: unavailableReason,
            onRetry: refresh,
            notice: notice,
            actions: actions,
            openingFile: openingFile,
            onOpenFile: { open($0.id) },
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
        .aidenHaptic(.selection, trigger: scope)
        .toolbar {
            ToolbarItem(placement: .primaryAction) {
                Button { Task { await refresh() } } label: { Label("Refresh", systemImage: "arrow.clockwise") }
                    .disabled(!target.isConnected || model.isLoading)
            }
            if AidenGitCommitScope.hasStagedFiles(files) || model.canRetryPendingMutation {
                ToolbarItem(placement: .primaryAction) { moreMenu }
            }
        }
        .sheet(item: Binding(
            get: { sheet == nil ? model.selectedDiff : nil },
            set: { if $0 == nil { model.dismissDiff() } }
        )) { AidenGitDiffSheet(diff: $0) }
        .sheet(item: $sheet) { sheet in
            switch sheet {
            case .branches: AidenWorkspaceBranchesSheet(model: model, target: target, workspace: workspace)
            case .compare: AidenWorkspaceCompareSheet(model: model, target: target, workspace: workspace)
            }
        }
        // A comparison diff still on its way when Compare closes must not
        // open over the review as if it were a working-tree diff.
        .onChange(of: sheet) { old, _ in
            if old == .compare { model.dismissDiff() }
        }
    }

    private var actions: AidenGitReviewScreen.Actions {
        // Nothing follows a commit in a review that never arrived.
        guard model.review != nil else { return .init(openBranches: { sheet = .branches }) }
        return .init(
            openBranches: { sheet = .branches },
            push: { Task { await preparePush() } },
            compare: { sheet = .compare },
            isPreparingPush: isPreparingPush,
            isEnabled: canAct
        )
    }

    private var moreMenu: some View {
        Menu {
            if AidenGitCommitScope.hasStagedFiles(files) {
                Section("Commit") {
                    Picker("Commit", selection: $scope) {
                        ForEach(AidenGitCommitScope.allCases) { scope in
                            Text(scope.title).tag(scope)
                        }
                    }
                }
            }
            if model.canRetryPendingMutation {
                Button("Retry Last Git Operation", systemImage: "arrow.counterclockwise") {
                    Task {
                        await target.run { client, isCurrent in
                            await model.retryPendingMutation(client: client, workspaceId: workspace.id, isCurrent: isCurrent)
                        }
                    }
                }
                .disabled(!canAct || model.isLoading)
            }
        } label: {
            Label("More", systemImage: "ellipsis")
        }
        .accessibilityIdentifier("git-more")
    }

    private var commitTitle: LocalizedStringKey {
        let count = scope.includedIds(in: files).count
        return count == 1 ? "Commit 1 file?" : "Commit \(count) files?"
    }

    private var confirmations: some View {
        review
            .aidenConfirmCover(isPresented: isConfirmingCommit, onDismiss: { isConfirmingCommit = false }) {
                AidenConfirmCard(
                    title: commitTitle,
                    message: "“\(AidenCommitSubject.of(commitMessage))” goes on \(branch) on \(computerName), exactly as reviewed here. Nothing is pushed.",
                    confirmTitle: "Commit",
                    isDestructive: false,
                    onCancel: { isConfirmingCommit = false },
                    onConfirm: {
                        isConfirmingCommit = false
                        Task { await commit() }
                    }
                )
            }
            .aidenConfirmCover(isPresented: isConfirmingPush, onDismiss: cancelPush) {
                AidenConfirmCard(
                    title: "Push the reviewed commit?",
                    message: "It goes to \(askedPush?.branch ?? "the current branch") on \(askedPush?.remote ?? "the remote"). Aiden never force-pushes.",
                    confirmTitle: "Push to \(askedPush?.remote ?? "remote")",
                    isDestructive: false,
                    onCancel: cancelPush,
                    onConfirm: {
                        isConfirmingPush = false
                        Task {
                            await target.run { client, isCurrent in
                                await model.push(client: client, workspaceId: workspace.id, isCurrent: isCurrent)
                            }
                        }
                    }
                )
            }
    }

    private func cancelPush() {
        isConfirmingPush = false
        model.dismissPush()
    }

    private func open(_ fileId: String) {
        guard let file = files.first(where: { $0.id == fileId }) else { return }
        openingFile = fileId
        Task {
            await target.run { client, isCurrent in
                await model.diff(client: client, workspaceId: workspace.id, file: file, isCurrent: isCurrent)
            }
            if openingFile == fileId { openingFile = nil }
        }
    }

    private func commit() async {
        guard model.canCommitReviewedChanges, !isCommitting else { return }
        let message = commitMessage.trimmingCharacters(in: .whitespacesAndNewlines)
        let stagedOnly = AidenGitCommitScope.resolved(scope, for: files).stagedOnly
        isCommitting = true
        defer { isCommitting = false }
        await target.run { client, isCurrent in
            let committed = await model.commit(
                client: client,
                workspaceId: workspace.id,
                message: message,
                stagedOnly: stagedOnly,
                isCurrent: isCurrent
            )
            // Clear only the message that was committed: a refresh that failed
            // afterwards doesn't undo the commit, and words typed while it ran
            // are a new message.
            guard isCurrent() else { return }
            if committed, commitMessage.trimmingCharacters(in: .whitespacesAndNewlines) == message {
                commitMessage = ""
            }
            // The workspace's uncommitted count drives the Git row's number
            // and a chat's run-changes card.
            await target.refreshWorkspaces()
        }
    }

    private func preparePush() async {
        guard !isPreparingPush else { return }
        isPreparingPush = true
        defer { isPreparingPush = false }
        await target.run { client, isCurrent in
            await model.preparePush(client: client, workspaceId: workspace.id, isCurrent: isCurrent)
            guard isCurrent(), let capability = model.pushCapability else { return }
            askedPush = capability
            isConfirmingPush = true
        }
    }

    private func refresh() async {
        await model.refresh(on: target, workspaceId: workspace.id)
    }
}

/// What names a commit: the first line of its message, shortened to fit a card.
enum AidenCommitSubject {
    static func of(_ message: String) -> String {
        let line = message.split(whereSeparator: \.isNewline)
            .lazy.map { $0.trimmingCharacters(in: .whitespaces) }
            .first { !$0.isEmpty } ?? ""
        return line.count > 120 ? "\(line.prefix(119))…" : line
    }
}
