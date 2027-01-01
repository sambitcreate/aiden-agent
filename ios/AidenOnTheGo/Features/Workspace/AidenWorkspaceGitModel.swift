import Foundation
import Observation

/// One workspace's Git on the Mac. Reading the review, making one change at a
/// time, and asking about a push each have a machine of their own.
@MainActor
@Observable
final class AidenWorkspaceGitModel {
    private(set) var review: AidenGitReview?
    private(set) var reviewSnapshotId: String?
    private(set) var commitCapability: AidenGitCapability?
    private(set) var branches: AidenGitBranches?
    private(set) var comparison: AidenGitComparison?
    private(set) var selectedDiff: AidenGitDiff?
    /// The push to confirm, with its destination. Nil until the Mac allows one.
    private(set) var pushCapability: AidenGitPushCapability?
    /// True while the review is read or a change is made.
    private(set) var isLoading = false
    /// True while a change is made, without the reads around it.
    private(set) var isChanging = false
    private(set) var canRetryPendingMutation = false
    var errorMessage: String?
    /// Why the last read of the review failed, kept after its alert is
    /// dismissed so a review that never arrived never reads as a clean tree.
    private(set) var loadFailure: String?
    var lastMessage: String?

    @ObservationIgnored private var reading = AidenGitReviewMachine()
    @ObservationIgnored private var change = AidenGitMutationMachine()
    @ObservationIgnored private var pushing = AidenGitPushMachine()
    /// The diff and the comparison each follow their newest request.
    @ObservationIgnored private var diffRead = AidenReadPhase<AidenGitDiff>()
    @ObservationIgnored private var comparing = AidenReadPhase<AidenGitComparison>()
    @ObservationIgnored private var branchesSnapshotId: String?
    private let haptics: any AidenHapticEmitting
    private let hapticScope = UUID()

    init(haptics: (any AidenHapticEmitting)? = nil) {
        self.haptics = haptics ?? AidenHapticCenter()
    }

    func setHapticsActive(_ active: Bool) {
        if active {
            haptics.activate(scope: hapticScope)
        } else {
            haptics.deactivate(scope: hapticScope)
        }
    }

    var canCommitReviewedChanges: Bool {
        commitCapability?.allowed == true && review?.files.isEmpty == false && reviewSnapshotId != nil && !isLoading
    }

    /// How many changes the computer counted but sent no file for. They exist, but this phone
    /// can't see them, so the review is neither clean nor committable.
    var hiddenChangeCount: Int? {
        guard let review, review.files.isEmpty, review.uncommitted > 0 else { return nil }
        return review.uncommitted
    }

    var commitUnavailableReason: String? {
        guard review != nil else { return nil }
        if hiddenChangeCount != nil {
            if commitCapability?.allowed != true, let reason = commitCapability?.reason {
                return String(localized: "Commit is unavailable because these changes are hidden. \(reason)")
            }
            return String(localized: "Commit is unavailable because these changes are hidden.")
        }
        guard commitCapability?.allowed != true else { return nil }
        return commitCapability?.reason ?? String(localized: "Commit is unavailable for this review.")
    }

    struct CachedGitSummary: Codable, Equatable, Sendable {
        let review: AidenGitReview
        let branches: AidenGitBranches?
    }

    // MARK: The review

    @discardableResult
    private func send(_ event: AidenGitReviewMachine.Event) -> [AidenGitReviewMachine.Effect] {
        let effects = reading.handle(event)
        if review != reading.review { review = reading.review }
        if reviewSnapshotId != reading.snapshotId { reviewSnapshotId = reading.snapshotId }
        if commitCapability != reading.capability { commitCapability = reading.capability }
        if loadFailure != reading.failure { loadFailure = reading.failure }
        showWhetherBusy()
        // Saved branches go with the saved review the Mac no longer stands by.
        if effects.contains(.forgetSaved), branchesSnapshotId == nil { branches = nil }
        return effects
    }

    private func showWhetherBusy() {
        let isBusy = reading.isReading || change.isRunning
        if isLoading != isBusy { isLoading = isBusy }
        if isChanging != change.isRunning { isChanging = change.isRunning }
    }

    /// Reads Git on the target's machine, showing the saved summary first so
    /// the branch and changed files are there at once. Git writes wait for the
    /// Mac's own review.
    func refresh(on target: AidenWorkspaceGitTarget, workspaceId: String) async {
        let snapshotCache = target.coordinator.readSnapshotCache
        let instanceId = target.context.instanceId
        let deviceId = target.context.deviceId
        let key = AidenReadSnapshotKey.gitSummary(workspaceId: workspaceId)
        let requestFence = snapshotCache.currentFence(for: instanceId)
        if review == nil,
           let cached = await snapshotCache.load(CachedGitSummary.self, key: key, instanceId: instanceId, deviceId: deviceId),
           target.holds(), review == nil {
            send(.foundSaved(cached.payload.review))
            if branches == nil { branches = cached.payload.branches }
        }
        guard target.isConnected else {
            let message = String(localized: "Connect to Aiden Agent to use Git.")
            errorMessage = message
            send(.unreachable(message))
            return
        }
        guard let client = target.client() else { return }
        let effects = await read(.refresh, client: client, workspaceId: workspaceId, isCurrent: target.holds)
        if effects.contains(.forgetSaved) {
            await snapshotCache.remove(key: key, instanceId: instanceId, deviceId: deviceId)
        } else if target.holds(), let review, reviewSnapshotId != nil {
            snapshotCache.enqueueSave(
                CachedGitSummary(review: review, branches: branches),
                key: key, instanceId: instanceId, deviceId: deviceId, expectedFence: requestFence
            )
        }
    }

    func refresh(
        client: AidenRemoteClient,
        workspaceId: String,
        isCurrent: @MainActor () -> Bool
    ) async {
        _ = await read(.refresh, client: client, workspaceId: workspaceId, isCurrent: isCurrent)
    }

    /// Runs the read `event` starts, if it starts one.
    private func read(
        _ event: AidenGitReviewMachine.Event,
        client: AidenRemoteClient,
        workspaceId: String,
        isCurrent: @MainActor () -> Bool
    ) async -> [AidenGitReviewMachine.Effect] {
        for case .read(let id) in send(event) {
            errorMessage = nil
            async let reviewAnswer = Self.answer { try await client.gitReview(workspaceId: workspaceId) }
            async let branchAnswer = Self.answer { try await client.gitBranches(workspaceId: workspaceId) }
            let (reviewResult, branchResult) = await (reviewAnswer, branchAnswer)
            guard reading.isCurrent(id) else { return [] }
            guard isCurrent() else { return send(.cancelled(id)) }

            var branchFailure: String?
            switch branchResult {
            case .success(let envelope):
                if case .branches(let value) = envelope.result {
                    branches = value
                    branchesSnapshotId = envelope.snapshotId
                }
            case .failure(let error):
                if !aidenIsCancellation(error) { branchFailure = error.localizedDescription }
            }
            switch reviewResult {
            case .success(let envelope):
                errorMessage = branchFailure
                guard case .review(let value) = envelope.result else { return send(.cancelled(id)) }
                return send(.answered(id, value, snapshotId: envelope.snapshotId, envelope.capability))
            case .failure(let error):
                if aidenIsCancellation(error) { return send(.cancelled(id)) }
                errorMessage = error.localizedDescription
                return send(.failed(id, error.localizedDescription))
            }
        }
        return []
    }

    private nonisolated static func answer(
        _ ask: @Sendable () async throws -> AidenGitResult
    ) async -> Result<AidenGitResult, Error> {
        do { return .success(try await ask()) } catch { return .failure(error) }
    }

    // MARK: Diffs and comparing

    func diff(
        client: AidenRemoteClient,
        workspaceId: String,
        file: AidenGitFile,
        comparisonMode: Bool = false,
        isCurrent: @MainActor () -> Bool
    ) async {
        let token = diffRead.begin()
        do {
            let result = comparisonMode
                ? try await client.gitComparisonDiff(
                    workspaceId: workspaceId,
                    comparisonId: comparison?.comparisonId ?? "",
                    fileId: file.id
                )
                : try await client.gitDiff(
                    workspaceId: workspaceId,
                    snapshotId: reviewSnapshotId ?? "",
                    fileId: file.id
                )
            guard isCurrent(), case .diff(let value) = result.result else {
                diffRead.cancel(token)
                return
            }
            if diffRead.finish(token, value) { selectedDiff = value }
        } catch {
            if aidenIsCancellation(error) || !isCurrent() {
                diffRead.cancel(token)
            } else if diffRead.fail(token, error.localizedDescription) {
                errorMessage = error.localizedDescription
            }
        }
    }

    /// Closes the shown diff and drops any diff still on its way.
    func dismissDiff() {
        diffRead.clear()
        selectedDiff = nil
    }

    /// True once the comparison asked for is there to show.
    @discardableResult
    func compare(client: AidenRemoteClient, workspaceId: String, baseRef: String, isCurrent: @MainActor () -> Bool) async -> Bool {
        comparing.clear()
        comparison = nil
        let token = comparing.begin()
        do {
            let result = try await client.compareGit(workspaceId: workspaceId, baseRef: baseRef)
            guard isCurrent(), case .comparison(let value) = result.result else {
                comparing.cancel(token)
                return false
            }
            guard comparing.finish(token, value) else { return false }
            comparison = value
            return true
        } catch {
            if aidenIsCancellation(error) || !isCurrent() {
                comparing.cancel(token)
            } else if comparing.fail(token, error.localizedDescription) {
                errorMessage = error.localizedDescription
            }
            return false
        }
    }

    // MARK: Push

    @discardableResult
    private func send(_ event: AidenGitPushMachine.Event) -> [AidenGitPushMachine.Effect] {
        let effects = pushing.handle(event)
        if pushCapability != pushing.ready { pushCapability = pushing.ready }
        return effects
    }

    func preparePush(client: AidenRemoteClient, workspaceId: String, isCurrent: @MainActor () -> Bool) async {
        for case .ask(let id) in send(.prepare) {
            do {
                let result = try await client.gitPushCapability(workspaceId: workspaceId)
                guard isCurrent(), case .pushCapability(let value) = result.result else {
                    send(.failed(id))
                    return
                }
                for case .sayWhyNot(let reason) in send(.answered(id, value, snapshotId: result.snapshotId)) {
                    errorMessage = reason ?? "Push is unavailable for this workspace state."
                    haptics.play(
                        .warning,
                        scope: hapticScope,
                        dedupeKey: "git-push-capability:\(result.snapshotId ?? workspaceId)"
                    )
                }
            } catch {
                send(.failed(id))
                guard !aidenIsCancellation(error), isCurrent() else { return }
                errorMessage = error.localizedDescription
                haptics.play(.error, scope: hapticScope)
            }
        }
    }

    /// The person decided against the push they were asked about.
    func dismissPush() {
        send(.dismiss)
    }

    func push(client: AidenRemoteClient, workspaceId: String, isCurrent: @escaping @MainActor () -> Bool) async {
        for case .push(let snapshot, let remote, let branch) in send(.confirm) {
            _ = await make(.push(snapshot: snapshot, remote: remote, branch: branch), client: client, workspaceId: workspaceId, isCurrent: isCurrent)
        }
    }

    // MARK: Changes

    private func send(_ event: AidenGitMutationMachine.Event) -> [AidenGitMutationMachine.Effect] {
        let effects = change.handle(event)
        if canRetryPendingMutation != change.canRetry { canRetryPendingMutation = change.canRetry }
        showWhetherBusy()
        return effects
    }

    /// True once the computer has made the commit, whether or not the
    /// refresh after it worked.
    @discardableResult
    func commit(client: AidenRemoteClient, workspaceId: String, message: String, stagedOnly: Bool, isCurrent: @escaping @MainActor () -> Bool) async -> Bool {
        guard canCommitReviewedChanges else { return false }
        let request = AidenGitChange.Request.commit(snapshot: reviewSnapshotId ?? "", message: message, stagedOnly: stagedOnly)
        return await makeAndReread(request, client: client, workspaceId: workspaceId, isCurrent: isCurrent)
    }

    @discardableResult
    func checkout(client: AidenRemoteClient, workspaceId: String, branch: String, isCurrent: @escaping @MainActor () -> Bool) async -> Bool {
        await makeAndReread(
            .checkout(snapshot: branchesSnapshotId ?? "", branch: branch), client: client, workspaceId: workspaceId, isCurrent: isCurrent
        )
    }

    @discardableResult
    func createBranch(client: AidenRemoteClient, workspaceId: String, name: String, isCurrent: @escaping @MainActor () -> Bool) async -> Bool {
        await makeAndReread(
            .createBranch(name: name, startPoint: branches?.current ?? "HEAD"), client: client, workspaceId: workspaceId, isCurrent: isCurrent
        )
    }

    @discardableResult
    func createWorktree(client: AidenRemoteClient, workspaceId: String, branch: String, name: String, isCurrent: @escaping @MainActor () -> Bool) async -> Bool {
        await makeAndReread(
            .createWorktree(branch: branch, name: name), client: client, workspaceId: workspaceId, isCurrent: isCurrent
        )
    }

    func retryPendingMutation(client: AidenRemoteClient, workspaceId: String, isCurrent: @escaping @MainActor () -> Bool) async {
        if await run(.retry, client: client, workspaceId: workspaceId, isCurrent: isCurrent) {
            _ = await read(.reread, client: client, workspaceId: workspaceId, isCurrent: isCurrent)
        }
    }

    private func makeAndReread(
        _ request: AidenGitChange.Request, client: AidenRemoteClient, workspaceId: String, isCurrent: @MainActor () -> Bool
    ) async -> Bool {
        guard await make(request, client: client, workspaceId: workspaceId, isCurrent: isCurrent) else { return false }
        _ = await read(.reread, client: client, workspaceId: workspaceId, isCurrent: isCurrent)
        return true
    }

    private func make(
        _ request: AidenGitChange.Request, client: AidenRemoteClient, workspaceId: String, isCurrent: @MainActor () -> Bool
    ) async -> Bool {
        await run(.make(request, key: UUID()), client: client, workspaceId: workspaceId, isCurrent: isCurrent)
    }

    private func run(
        _ event: AidenGitMutationMachine.Event, client: AidenRemoteClient, workspaceId: String, isCurrent: @MainActor () -> Bool
    ) async -> Bool {
        for case .send(let mutation) in send(event) {
            errorMessage = nil
            do {
                let value = try await Self.send(mutation, client: client, workspaceId: workspaceId)
                guard isCurrent() else {
                    _ = send(.ended(key: mutation.key, .unknown))
                    return false
                }
                var event: AidenHapticEvent = .success
                if case .mutation(let result) = value.result {
                    lastMessage = result.warning.map { "\(result.message) \($0)" } ?? result.message
                    if result.warning != nil { event = .warning }
                }
                _ = send(.ended(key: mutation.key, .made))
                haptics.play(event, scope: hapticScope, dedupeKey: "git:\(workspaceId):\(mutation.key.uuidString)")
                return true
            } catch {
                if aidenIsCancellation(error) || !isCurrent() {
                    _ = send(.ended(key: mutation.key, .unknown))
                    return false
                }
                let isUnknown = shouldRetainForReconciliation(error)
                _ = send(.ended(key: mutation.key, isUnknown ? .unknown : .refused))
                errorMessage = isUnknown
                    ? "\(error.localizedDescription) Reconnect, then use Retry Last Git Operation to reconcile safely."
                    : error.localizedDescription
                haptics.play(isUnknown ? .warning : .error, scope: hapticScope)
                return false
            }
        }
        return false
    }

    private static func send(_ mutation: AidenGitChange, client: AidenRemoteClient, workspaceId: String) async throws -> AidenGitResult {
        let key = mutation.key
        switch mutation.request {
        case .commit(let snapshot, let message, let stagedOnly):
            return try await client.commitGit(
                workspaceId: workspaceId, snapshotId: snapshot, message: message, stagedOnly: stagedOnly, idempotencyKey: key
            )
        case .checkout(let snapshot, let branch):
            return try await client.checkoutGitBranch(
                workspaceId: workspaceId, branch: branch, snapshotId: snapshot, idempotencyKey: key
            )
        case .createBranch(let name, let startPoint):
            return try await client.createGitBranch(
                workspaceId: workspaceId, name: name, startPoint: startPoint, idempotencyKey: key
            )
        case .push(let snapshot, let remote, let branch):
            return try await client.pushGit(
                workspaceId: workspaceId, snapshotId: snapshot, remote: remote, branch: branch, idempotencyKey: key
            )
        case .createWorktree(let branch, let name):
            return try await client.createGitWorktree(
                workspaceId: workspaceId, branch: branch, name: name, idempotencyKey: key
            )
        }
    }

    func shouldRetainForReconciliation(_ error: Error) -> Bool {
        AidenRemoteFailureClassification.isAmbiguous(error, policy: .cachedRejectionLedger)
    }
}

/// The machine Git runs on: the one Workspace Settings opened under. A `selected`
/// context is the selected machine's until the selection moves; an `owner`
/// context is its own machine's while that pairing lasts.
@MainActor
struct AidenWorkspaceGitTarget {
    let coordinator: AidenRemoteCoordinator
    let context: AidenRemoteRequestContext

    var isConnected: Bool {
        guard context.scope == .owner else { return coordinator.connectionState == .connected }
        return coordinator.hosts.connection(for: context.instanceId)?.connectionState == .connected
    }

    func holds() -> Bool {
        coordinator.holds(context)
    }

    func client() -> AidenRemoteClient? {
        guard holds() else { return nil }
        return try? coordinator.remoteClient(for: context)
    }

    /// Runs `operation` against this machine, never whichever is selected now.
    /// Nil when the machine can't be asked.
    @discardableResult
    func run<Value>(
        _ operation: @MainActor (AidenRemoteClient, @escaping @MainActor () -> Bool) async -> Value
    ) async -> Value? {
        guard let client = client() else { return nil }
        return await operation(client, holds)
    }

    /// Reads the target machine's workspace list again, as after a new worktree.
    func refreshWorkspaces() async {
        guard holds() else { return }
        if context.scope == .owner {
            try? await coordinator.hosts.connection(for: context.instanceId)?.refreshWorkspacesForPoll()
        } else {
            await coordinator.refreshWorkspaces()
        }
    }
}
