import Foundation
import Observation

/// An opaque lease on one paired machine. `generation` prevents an A -> B -> A
/// switch from making work started during the first A activation current
/// again. `hostGeneration` says whether the machine's pairing is still the one
/// this context was issued under, whatever the selection did since.
struct AidenRemoteRequestContext: Equatable, Hashable, Sendable {
    /// What may use the context. `selected` work stops once the selection
    /// moves. `owner` work belongs to its machine and carries on until that
    /// machine's lease ends.
    enum Scope: Sendable {
        case selected
        case owner
    }

    let instanceId: String
    let deviceId: String
    let generation: Int
    let hostGeneration: Int
    let scope: Scope

    init(
        instanceId: String,
        deviceId: String,
        generation: Int,
        hostGeneration: Int = 0,
        scope: Scope = .selected
    ) {
        self.instanceId = instanceId
        self.deviceId = deviceId
        self.generation = generation
        self.hostGeneration = hostGeneration
        self.scope = scope
    }
}

extension AidenRemoteRequestContext {
    /// The owner of a model with no machine: a read-only fixture, or a screen
    /// opened with nothing paired. It is never live.
    static let noMachine = AidenRemoteRequestContext(
        instanceId: "",
        deviceId: "",
        generation: 0,
        scope: .owner
    )
}

/// What a connection asks of whoever owns it: the saved pairing, the caches,
/// and the app-wide error. A connection with no delegate is on its own, so it
/// counts as selected, keeps its installation in memory, and has nothing to
/// persist.
@MainActor
protocol AidenHostConnectionDelegate: AnyObject {
    /// False keeps this connection's results out of app-wide state. They still
    /// land on the connection itself.
    func hostConnectionIsSelected(_ connection: AidenHostConnection) -> Bool
    /// The saved record for this connection, or nil once it was forgotten.
    func hostConnectionSavedInstallation(_ connection: AidenHostConnection) -> AidenInstallation?
    func hostConnectionSavedWorkspaces(_ connection: AidenHostConnection) async -> [AidenWorkspace]?
    func hostConnectionWillConnect(_ connection: AidenHostConnection)
    func hostConnection(_ connection: AidenHostConnection, didReceive server: AidenServer) throws
    func hostConnection(
        _ connection: AidenHostConnection,
        didNegotiate capabilities: [AidenRemoteCapability],
        confirmedBy server: AidenServer
    ) throws
    func hostConnectionDidApplyWorkspaceSnapshot(_ connection: AidenHostConnection)
    func hostConnection(_ connection: AidenHostConnection, didFailWith error: Error)
    /// The selected machine's credential was revoked. `route` is the attempt that
    /// found out: only a probe holds a scheduler slot, so only there must the
    /// next machine's connect stay out of the attempt.
    func hostConnectionWasRevoked(_ connection: AidenHostConnection, over route: AidenHostConnection.ConnectRoute) async
    /// A machine other than the selected one had its credential revoked. Its
    /// cached data stays while a view is on screen showing it. A view under a
    /// full-screen cover counts as gone, because `.onDisappear` fires for it.
    func hostConnectionWasRevokedInBackground(_ connection: AidenHostConnection) async
    /// The machine can't go on without being paired again.
    func hostConnectionNeedsPairing(_ connection: AidenHostConnection)
}

/// One paired machine's live connection: its state, its client, and the
/// generations that make late answers and old request contexts go stale.
@MainActor
@Observable
final class AidenHostConnection {
    /// How an attempt reaches the machine. A person waits on `interactive`, and
    /// its failure is theirs to see. `probe` is a background check: it gives up
    /// rather than waits, and it never touches the app-wide error.
    enum ConnectRoute: Equatable, Sendable {
        case interactive
        case probe
    }

    private struct ActiveClientKey: Equatable {
        let instanceId: String
        let deviceId: String
        let credentialScope: String
        let generation: Int
    }

    private struct CachedClient {
        let key: ActiveClientKey
        let client: AidenRemoteClient
    }

    private struct ConnectInFlightTask {
        let attempt: Int
        let work: Task<Void, Never>
    }

    let instanceId: String
    private(set) var installation: AidenInstallation
    private(set) var lifecycle: AidenHostConnectionLifecycle
    var connectionState: AidenRemoteConnectionState { lifecycle.connectionState }
    var connectionIssue: AidenConnectionIssue? { lifecycle.connectionIssue }
    private(set) var server: AidenServer?
    /// The machine's workspaces as this phone shows them: the confirmed list
    /// with this phone's unanswered Workspace Settings edits on top.
    private(set) var workspaces: [AidenWorkspace] = []
    /// The workspaces as the machine last described them. Only this is saved
    /// to disk, and a rollback falls back to it.
    private(set) var confirmedWorkspaces: [AidenWorkspace] = []
    /// This phone's unanswered edits for each workspace id, oldest first.
    /// A reply or a fresh list changes `confirmedWorkspaces` only, so an edit
    /// stays on top until its own save settles.
    private var workspaceEdits: [String: [AidenWorkspaceEdit]] = [:]
    private var nextWorkspaceEditVersion = 0
    /// For each workspace id, revisions this phone's own saves replaced. A list
    /// read before a save landed still carries one; it never undoes the save.
    private var supersededWorkspaceRevisions: [String: Set<String>] = [:]
    /// Workspaces this phone asked the machine to remove, hidden until the
    /// machine answers. They stay in the confirmed list, so a refusal shows
    /// them again as the machine last described them.
    private var hiddenWorkspaceIds: Set<String> = []
    /// The activation lease every request context carries. A reconnect leaves
    /// it alone, so contexts survive a dropped network. Each arrival of the
    /// selection moves it, so A -> B -> A can't make an old context current
    /// again.
    var generation: Int { lifecycle.generation }
    /// The machine's own lease, which `isLive` compares. Only a re-pairing,
    /// `disconnect()`, or a revocation moves it. The selection never does, so
    /// owner work survives the selection leaving and coming back.
    var hostGeneration: Int { lifecycle.hostGeneration }
    /// Moves on every connect attempt, so a late answer from an earlier attempt
    /// is dropped.
    var connectionGeneration: Int { lifecycle.connectionGeneration }
    var isRevoked: Bool { lifecycle.isRevoked }
    /// Revoked with its cached data still in place, because a view is showing
    /// it. `completeRevokedPurge(instanceId:)` ends this.
    var isPurgePending: Bool { lifecycle.isPurgePending }
    @ObservationIgnored weak var delegate: (any AidenHostConnectionDelegate)?

    private let loadCredential: () throws -> String
    private let clientFactory: AidenRemoteCoordinator.ClientFactory
    private let probeClientFactory: AidenRemoteCoordinator.ClientFactory
    private var cachedClient: CachedClient?
    private var cachedProbeClient: CachedClient?
    @ObservationIgnored private var sharedConditionalCache: (key: ActiveClientKey, cache: AidenConditionalResponseCache)?
    @ObservationIgnored private var connectInFlightTask: ConnectInFlightTask?
    /// Waits out a connect's `timeout`. A test replaces it to say when the
    /// deadline passes, rather than racing a real one.
    @ObservationIgnored var waitForDeadline: @MainActor (TimeInterval) async -> Void = { timeout in
        try? await Task.sleep(nanoseconds: UInt64(timeout * 1_000_000_000))
    }

    /// `probeClientFactory` defaults to `clientFactory`, so a test's one fake
    /// transport carries both.
    init(
        installation: AidenInstallation,
        credential: @escaping () throws -> String,
        clientFactory: @escaping AidenRemoteCoordinator.ClientFactory,
        probeClientFactory: AidenRemoteCoordinator.ClientFactory? = nil,
        generation: Int = 0,
        hostGeneration: Int = 0,
        connectionGeneration: Int = 0
    ) {
        instanceId = installation.id
        self.installation = installation
        loadCredential = credential
        self.clientFactory = clientFactory
        self.probeClientFactory = probeClientFactory ?? clientFactory
        self.lifecycle = AidenHostConnectionLifecycle(
            generation: generation,
            hostGeneration: hostGeneration,
            connectionGeneration: connectionGeneration
        )
    }

    /// Which connect failures raise the shell-wide alert.
    enum ErrorReporting: Sendable {
        /// Every interactive failure (manual Retry, switching computers).
        case all
        /// Serious failures (e.g. untrusted certificate), skipping plain out-of-reach
        /// on app launch because the page already shows it with Try again.
        case excludingOutOfReach
        /// Suppresses the alert (foreground reconnect while an editor sheet may be up).
        case none

        func reports(_ error: Error, fromConnectAttempt: Bool) -> Bool {
            switch self {
            case .all: true
            case .excludingOutOfReach: !(fromConnectAttempt && AidenConnectionIssue.classify(error).isOutOfReach)
            case .none: false
            }
        }
    }

    /// `timeout` bounds the whole attempt. Past it, a machine that hasn't
    /// answered goes offline and whatever is still running stops.
    func connect(
        over route: ConnectRoute = .interactive,
        timeout: TimeInterval? = nil,
        errorReporting: ErrorReporting = .all
    ) async {
        guard let started = lifecycle.beginConnect(over: route) else { return }
        let attempt = started.attempt
        if started.notifyWillConnect {
            delegate?.hostConnectionWillConnect(self)
        }
        let work = Task { await run(attempt: attempt, over: route, errorReporting: errorReporting) }
        connectInFlightTask = ConnectInFlightTask(attempt: attempt, work: work)
        let waitForDeadline = waitForDeadline
        let deadline = timeout.map { timeout in
            Task {
                await waitForDeadline(timeout)
                // An attempt that ended can still be running, such as a revocation
                // finishing its purge.
                guard !Task.isCancelled, isCurrent(attempt: attempt) else { return }
                await expire(attempt: attempt, over: route, errorReporting: errorReporting)
                work.cancel()
            }
        }
        await withTaskCancellationHandler {
            await work.value
        } onCancel: {
            work.cancel()
        }
        deadline?.cancel()
        lifecycle.finishConnect(attempt: attempt)
        if connectInFlightTask?.attempt == attempt {
            connectInFlightTask = nil
        }
    }

    /// Offline, or checking again after being offline. Each probe passes through
    /// `.connecting`, and that isn't news of the machine coming back.
    var isKnownOffline: Bool { lifecycle.isKnownOffline }

    /// Connected, or checking again after being connected. A machine that
    /// hasn't answered since launch isn't known online, whatever its saved rows
    /// say.
    var isKnownOnline: Bool { lifecycle.isKnownOnline }

    /// True while the newest attempt is running. `connectionState` can't say:
    /// it starts at `.connecting`, and `disconnect()` returns it there, with
    /// nothing in flight either time.
    var isConnectInFlight: Bool { lifecycle.isConnectInFlight }

    /// True while a known-online connection is silently revalidating without
    /// leaving `.connected`.
    var isRevalidating: Bool { lifecycle.isRevalidating }

    /// Stops the attempt in flight and puts the machine back where it stood
    /// before it. Only `connectionGeneration` moves, so every live context stays
    /// live. A machine that had never settled stays at `.connecting`, with
    /// `isConnectInFlight` false, until something connects it again. One that
    /// already answered stays `.connected`: only negotiation was left to stop.
    ///
    /// With `route`, only an attempt over that route stops. The scheduler passes
    /// `.probe`, so an interactive connect that took over from its probe isn't
    /// cut short by the app leaving the foreground.
    func cancelConnect(over route: ConnectRoute? = nil) {
        guard let cancelled = lifecycle.cancelConnect(over: route) else { return }
        if connectInFlightTask?.attempt == cancelled.cancelledAttempt {
            connectInFlightTask?.work.cancel()
            connectInFlightTask = nil
        }
    }

    /// Ends this connection's lease: contexts and answers from before this
    /// call go stale. The state returns to where a new connection starts.
    func disconnect() {
        lifecycle.disconnect()
        cachedClient = nil
        cachedProbeClient = nil
        sharedConditionalCache = nil
        server = nil
        workspaceEdits = [:]
        supersededWorkspaceRevisions = [:]
        hiddenWorkspaceIds = []
        confirmedWorkspaces = []
        workspaces = []
    }

    func requestContext(
        scope: AidenRemoteRequestContext.Scope = .selected
    ) throws -> AidenRemoteRequestContext {
        guard !isRevoked else { throw AidenRemoteClientError.installationChanged }
        return AidenRemoteRequestContext(
            instanceId: instanceId,
            deviceId: installation.deviceId,
            generation: generation,
            hostGeneration: hostGeneration,
            scope: scope
        )
    }

    /// True while `context` is this machine's and its lease hasn't ended.
    func isLive(_ context: AidenRemoteRequestContext) -> Bool {
        !isRevoked
            && context.instanceId == instanceId
            && context.deviceId == installation.deviceId
            && context.hostGeneration == hostGeneration
    }

    func client() throws -> AidenRemoteClient {
        guard !isRevoked else { throw AidenRemoteClientError.missingCredential }
        // The cache key changes whenever the installation's device identity,
        // its credential scope, or the generation does, so a hit never needs
        // the Keychain read below.
        if let cachedClient, cachedClient.key == clientKey {
            return cachedClient.client
        }
        return try client(credential: nonEmptyCredential())
    }

    /// For connect checks and Inbox polling. It fails fast rather than waits
    /// for a network, so one unreachable machine can't hold a connect slot. The
    /// client from `client()` keeps the interactive policy.
    func probeClient() throws -> AidenRemoteClient {
        guard !isRevoked else { throw AidenRemoteClientError.missingCredential }
        if let cachedProbeClient, cachedProbeClient.key == clientKey {
            return cachedProbeClient.client
        }
        return try probeClient(credential: nonEmptyCredential())
    }

    func handleConnectionError(_ error: Error) async {
        await record(error, over: .interactive, fromConnectAttempt: false)
    }

    /// What a failed Inbox poll says about the machine. It counts as a probe: a
    /// transport failure takes a machine that said it was connected offline, and
    /// nothing reaches the app-wide error, because nobody was waiting on it.
    /// `connectionGeneration` is where it stood when the poll began. A connect
    /// since then, or one under way, knows better than a poll that was already
    /// out, so the failure is dropped. Revocation always counts. False when
    /// dropped.
    func handlePollError(_ error: Error, sinceConnect generation: Int) async -> Bool {
        let isRevocation = (error as? AidenRemoteClientError)?.isCredentialRevoked == true
        guard lifecycle.acceptsPollError(sinceConnect: generation, isRevocation: isRevocation) else { return false }
        await record(error, over: .probe)
        return true
    }

    /// Reads the workspace list again for a poll that found a chat outside it.
    /// A connect that ran meanwhile has answered with a newer list. A failure
    /// after the lease ended is the old pairing's, so it surfaces as cancellation.
    func refreshWorkspacesForPoll() async throws {
        let context = try requestContext(scope: .owner)
        let generation = connectionGeneration
        let workspaces: [AidenWorkspace]
        do {
            workspaces = try await probeClient().workspaces()
        } catch {
            guard isLive(context) else { throw CancellationError() }
            throw error
        }
        try Task.checkCancellation()
        guard isLive(context), connectionGeneration == generation else { return }
        applyWorkspaceSnapshot(workspaces)
    }

    /// The machine's own list: it replaces the confirmed list, and this
    /// phone's unanswered edits stay on top of it.
    func applyWorkspaceSnapshot(_ workspaces: [AidenWorkspace]) {
        confirmedWorkspaces = keepingOwnSaves(in: workspaces)
        showWorkspaces()
    }

    // MARK: Unanswered Workspace Settings edits

    /// Shows an edit on top of the confirmed workspace until
    /// `settleWorkspaceEdits` drops it. Returns the edit's version.
    func addWorkspaceEdit(
        workspaceId: String,
        name: String?,
        permission: AidenWorkspacePermission?,
        memoryEnabled: Bool?
    ) -> Int {
        nextWorkspaceEditVersion &+= 1
        workspaceEdits[workspaceId, default: []].append(AidenWorkspaceEdit(
            version: nextWorkspaceEditVersion,
            name: name,
            permission: permission,
            memoryEnabled: memoryEnabled
        ))
        showWorkspaces()
        return nextWorkspaceEditVersion
    }

    /// Drops the edits with these versions, once their save has settled, and
    /// puts the machine's answer for the workspace into the confirmed list.
    /// Newer edits of the workspace stay on top.
    /// `superseding` is the revision the save replaced.
    /// An answer that arrives after a newer list keeps out of the way: it never
    /// brings back a workspace that list no longer has, or puts an older copy
    /// over a newer one (see `answer(_:replaces:superseded:)`).
    func settleWorkspaceEdits(
        _ versions: Set<Int>,
        workspaceId: String,
        confirmed: AidenWorkspace? = nil,
        superseding revision: String? = nil
    ) {
        if let revision, revision != confirmed?.revision {
            supersededWorkspaceRevisions[workspaceId, default: []].insert(revision)
        }
        if let confirmed,
           let current = confirmedWorkspaces.first(where: { $0.id == workspaceId }),
           Self.answer(confirmed, replaces: current, superseded: supersededWorkspaceRevisions[workspaceId] ?? []) {
            confirmedWorkspaces = Self.replacing(confirmed, in: confirmedWorkspaces)
        }
        let remaining = (workspaceEdits[workspaceId] ?? []).filter { !versions.contains($0.version) }
        workspaceEdits[workspaceId] = remaining.isEmpty ? nil : remaining
        showWorkspaces()
    }

    /// Whether a save's answer goes over the confirmed copy. The machine
    /// accepted the save only on the revision it replaced, so a copy at that
    /// revision, or at one this phone's saves replaced earlier, is older than
    /// the answer. Any other copy was written after the save landed unless it
    /// is strictly older: the machine's times are in milliseconds, so two
    /// writes can share one, and a shared time keeps the confirmed copy.
    private static func answer(
        _ answer: AidenWorkspace,
        replaces current: AidenWorkspace,
        superseded: Set<String>
    ) -> Bool {
        guard !superseded.contains(answer.revision) else { return false }
        return current.revision == answer.revision
            || superseded.contains(current.revision)
            || current.updatedAt < answer.updatedAt
    }

    /// Hides a workspace this phone asked the machine to remove until
    /// `showWorkspace` puts it back: on a refusal, or once the machine's list
    /// has replaced the confirmed one.
    func hideWorkspace(_ workspaceId: String) {
        guard hiddenWorkspaceIds.insert(workspaceId).inserted else { return }
        showWorkspaces()
    }

    func showWorkspace(_ workspaceId: String) {
        guard hiddenWorkspaceIds.remove(workspaceId) != nil else { return }
        showWorkspaces()
    }

    /// True while an edit of the workspace with this version is still shown.
    func hasWorkspaceEdit(_ version: Int, workspaceId: String) -> Bool {
        workspaceEdits[workspaceId]?.contains { $0.version == version } == true
    }

    /// A list's copy of a workspace whose revision one of this phone's saves
    /// already replaced gives way to the confirmed copy that save left.
    private func keepingOwnSaves(in workspaces: [AidenWorkspace]) -> [AidenWorkspace] {
        guard !supersededWorkspaceRevisions.isEmpty else { return workspaces }
        let current = Dictionary(confirmedWorkspaces.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        return workspaces.map { workspace in
            guard let replaced = supersededWorkspaceRevisions[workspace.id],
                  replaced.contains(workspace.revision),
                  let kept = current[workspace.id],
                  !replaced.contains(kept.revision) else { return workspace }
            return kept
        }
    }

    private func dropWorkspaceEdits() {
        supersededWorkspaceRevisions = [:]
        guard !workspaceEdits.isEmpty || !hiddenWorkspaceIds.isEmpty else { return }
        workspaceEdits = [:]
        hiddenWorkspaceIds = []
        workspaces = confirmedWorkspaces
    }

    private func showWorkspaces() {
        workspaces = shown(confirmedWorkspaces)
        delegate?.hostConnectionDidApplyWorkspaceSnapshot(self)
    }

    /// The confirmed list as this phone shows it: unanswered edits on top, and
    /// workspaces waiting to be removed left out.
    private func shown(_ confirmed: [AidenWorkspace]) -> [AidenWorkspace] {
        let edited = Self.overlaying(workspaceEdits, on: confirmed)
        guard !hiddenWorkspaceIds.isEmpty else { return edited }
        return edited.filter { !hiddenWorkspaceIds.contains($0.id) }
    }

    private static func overlaying(
        _ edits: [String: [AidenWorkspaceEdit]],
        on confirmed: [AidenWorkspace]
    ) -> [AidenWorkspace] {
        guard !edits.isEmpty else { return confirmed }
        return confirmed
            .map { workspace in
                (edits[workspace.id] ?? []).reduce(into: workspace) { shown, edit in
                    if let name = edit.name { shown.name = name }
                    if let permission = edit.permission { shown.permission = permission }
                    if let memoryEnabled = edit.memoryEnabled { shown.memoryEnabled = memoryEnabled }
                }
            }
            .sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
    }

    private static func replacing(_ workspace: AidenWorkspace, in workspaces: [AidenWorkspace]) -> [AidenWorkspace] {
        (workspaces.filter { $0.id != workspace.id } + [workspace])
            .sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
    }

    /// Existing pairings predate the progress opt-in field. Upgrade them only
    /// after the authenticated server advertises the matching feature. A
    /// failed additive negotiation is non-fatal and leaves progress hidden.
    /// A `/server` answer for another instance is not: the connection goes
    /// offline, as on the first check, and this returns false.
    @discardableResult
    func negotiateProgressCapabilitiesIfNeeded(
        server: AidenServer,
        client: AidenRemoteClient,
        attempt: Int,
        over route: ConnectRoute = .interactive,
        errorReporting: ErrorReporting = .all
    ) async -> Bool {
        guard isCurrent(attempt: attempt) else { return true }
        var requested: [AidenRemoteCapability] = []
        if server.supportsChatTasks { requested.append(.tasksRead) }
        if server.supportsChatAgents { requested.append(.agentsRead) }
        if server.supportsQuestionPrompts { requested.append(.questionsRespond) }
        if server.supportsChatSkills { requested.append(.skillsInvoke) }
        if server.supportsPhoneRunControl { requested += [.runsObserve, .runsControl] }
        if server.supportsMobileSimulators { requested.append(.simulatorsMobile) }
        if server.supportsBotCards { requested.append(.botCards) }
        if server.offersBotActivity { requested.append(.botActivity) }
        if server.features.contains("chat-ui-panels-enabled-v1") { requested.append(contentsOf: [.appControlsRead, .appControlsRespond]) }
        guard !requested.isEmpty, let installation = savedInstallation else { return true }
        let missing = requested.filter {
            !installation.deviceCapabilities.contains($0)
                || installation.serverCapabilities?.contains($0) != true
        }
        guard !missing.isEmpty else { return true }
        let chunks = AidenRemoteCapability.chunkForDeviceCapabilitiesRequest(missing)
        for chunk in chunks {
            let negotiatedCapabilities: [AidenRemoteCapability]
            let refreshedServer: AidenServer
            do {
                negotiatedCapabilities = try await client.updateDeviceCapabilities(accepts: chunk)
                guard isCurrent(attempt: attempt) else { return true }
                refreshedServer = try await client.server()
                guard isCurrent(attempt: attempt) else { return true }
            } catch let error where aidenIsCancellation(error) {
                return true
            } catch let error as AidenRemoteClientError where error.isCredentialRevoked {
                await handleRevocationDuringNegotiation(error, attempt: attempt, over: route)
                return false
            } catch let error as AidenRemoteClientError {
                if case .invalidResponse = error {
                    await record(error, over: route, recordsFailureState: false, errorReporting: errorReporting)
                    return false
                }
                // Feature discovery and the device-capability update are additive;
                // older Macs remain connected with the existing feature set.
                return true
            } catch {
                await handleRevocationDuringNegotiation(error, attempt: attempt, over: route)
                return true
            }
            guard refreshedServer.instanceId == instanceId else {
                await record(
                    AidenRemoteContractError.invalidPairingExchange,
                    over: route,
                    fromConnectAttempt: true,
                    errorReporting: errorReporting
                )
                return false
            }
            self.server = refreshedServer
            do {
                try delegate?.hostConnection(self, didNegotiate: negotiatedCapabilities, confirmedBy: refreshedServer)
            } catch {
                await record(error, over: route, recordsFailureState: false, errorReporting: errorReporting)
                return false
            }
        }
        return true
    }

    // MARK: Writes from the owner

    /// Picks up a re-pairing or a saved change to this machine's record.
    func adopt(installation: AidenInstallation) {
        guard installation.id == instanceId, installation != self.installation else { return }
        self.installation = installation
    }

    /// What the coordinator learned about this machine outside its connect.
    func apply(_ event: AidenHostConnectionLifecycle.OwnerEvent) {
        var next = lifecycle
        let effects = next.apply(event)
        if next != lifecycle { lifecycle = next }
        for effect in effects {
            switch effect {
            case .notifyNeedsPairing: delegate?.hostConnectionNeedsPairing(self)
            }
        }
    }

    #if DEBUG
    func adopt(connectionState: AidenRemoteConnectionState) {
        if lifecycle.adopt(connectionState: connectionState) {
            delegate?.hostConnectionNeedsPairing(self)
        }
    }

    func adopt(connectionIssue: AidenConnectionIssue?) {
        lifecycle.adopt(connectionIssue: connectionIssue)
    }
    #endif

    func adopt(server: AidenServer?) {
        self.server = server
    }

    /// A list the coordinator changed in place. A workspace it left as shown
    /// keeps its confirmed copy, so an unanswered edit never becomes confirmed.
    func adopt(workspaces: [AidenWorkspace]) {
        let shown = Dictionary(self.workspaces.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        let confirmed = Dictionary(confirmedWorkspaces.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        let listed = Set(workspaces.map(\.id))
        // A workspace waiting to be removed isn't shown, so the list leaves it
        // out without the machine having removed it. A list cleared while the
        // machine connects keeps nothing, so a removal that fails can't show
        // that workspace alone on it; the hidden mark stays until it settles.
        let waitingRemoval = workspaces.isEmpty ? [] : confirmedWorkspaces.filter {
            hiddenWorkspaceIds.contains($0.id) && !listed.contains($0.id)
        }
        let adopted = workspaces.map { workspace in
            guard workspaceEdits[workspace.id] != nil, shown[workspace.id] == workspace,
                  let original = confirmed[workspace.id] else { return workspace }
            return original
        }
        confirmedWorkspaces = waitingRemoval.isEmpty ? adopted : (adopted + waitingRemoval)
            .sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
        self.workspaces = self.shown(confirmedWorkspaces)
    }

    func advanceGeneration() {
        lifecycle.advanceGeneration()
    }

    /// A new pairing replaced the one earlier contexts were issued under.
    func advanceHostGeneration() {
        lifecycle.advanceHostGeneration()
        dropWorkspaceEdits()
    }

    func advanceConnectionGeneration() {
        lifecycle.advanceConnectionGeneration()
    }

    /// A revoked connection stays revoked: its credential is gone for good, so
    /// it issues no context or client and never connects again.
    func markRevoked() {
        lifecycle.markRevoked()
        dropWorkspaceEdits()
    }

    /// Revoked, with the purge held back until the views showing this machine
    /// have gone. Nothing here reconnects it, so it stops at `.needsPairing`.
    func markRevokedWithPurgePending() {
        let firstRevoke = lifecycle.markRevokedWithPurgePending()
        dropWorkspaceEdits()
        if firstRevoke {
            delegate?.hostConnectionNeedsPairing(self)
        }
    }

    func purgeStarted() {
        lifecycle.purgeStarted()
    }

    var isSelected: Bool {
        delegate?.hostConnectionIsSelected(self) ?? true
    }

    // MARK: Private

    private var savedInstallation: AidenInstallation? {
        guard let delegate else { return installation }
        return delegate.hostConnectionSavedInstallation(self)
    }

    private var clientKey: ActiveClientKey {
        ActiveClientKey(
            instanceId: instanceId,
            deviceId: installation.deviceId,
            credentialScope: installation.credentialScope,
            generation: generation
        )
    }

    /// Every attempt lands on this machine's own connection, selected or not.
    /// The selection leaving stops a running attempt through `cancelConnect()`.
    private func isCurrent(attempt: Int) -> Bool {
        lifecycle.isCurrent(attempt: attempt)
    }

    private func run(attempt: Int, over route: ConnectRoute, errorReporting: ErrorReporting) async {
        await seedSavedWorkspaces(attempt: attempt)
        do {
            let credential = try nonEmptyCredential()
            let client = route == .probe
                ? try probeClient(credential: credential)
                : try client(credential: credential)
            try await load(using: client, attempt: attempt, over: route, errorReporting: errorReporting)
        } catch {
            guard isCurrent(attempt: attempt) else { return }
            await record(error, over: route, fromConnectAttempt: true, errorReporting: errorReporting)
        }
    }

    private func expire(attempt: Int, over route: ConnectRoute, errorReporting: ErrorReporting) async {
        guard lifecycle.expireConnect(attempt: attempt) else { return }
        await record(URLError(.timedOut), over: route, fromConnectAttempt: true, errorReporting: errorReporting)
    }

    private func record(
        _ error: Error,
        over route: ConnectRoute,
        fromConnectAttempt: Bool = false,
        recordsFailureState: Bool = true,
        errorReporting: ErrorReporting = .all
    ) async {
        if let clientError = error as? AidenRemoteClientError, clientError.isCredentialRevoked {
            if let delegate {
                if isSelected {
                    await delegate.hostConnectionWasRevoked(self, over: route)
                } else {
                    await delegate.hostConnectionWasRevokedInBackground(self)
                }
            } else {
                lifecycle.revokeStandalone()
                cachedClient = nil
                cachedProbeClient = nil
                sharedConditionalCache = nil
                server = nil
                workspaces = []
            }
            return
        }
        if recordsFailureState {
            let isServerError: Bool
            if let clientError = error as? AidenRemoteClientError, case .server = clientError {
                isServerError = true
            } else {
                isServerError = false
            }
            guard lifecycle.recordNonRevocationFailure(
                isServerError: isServerError,
                fromConnectAttempt: fromConnectAttempt,
                issue: AidenConnectionIssue.classify(error)
            ) else { return }
        }
        if route == .interactive, errorReporting.reports(error, fromConnectAttempt: fromConnectAttempt) {
            delegate?.hostConnection(self, didFailWith: error)
        }
    }

    private func nonEmptyCredential() throws -> String {
        let credential = try loadCredential()
        guard !credential.isEmpty else { throw AidenRemoteClientError.missingCredential }
        return credential
    }

    private func conditionalCache(for key: ActiveClientKey) -> AidenConditionalResponseCache {
        if let existing = sharedConditionalCache, existing.key == key {
            return existing.cache
        }
        let cache = AidenConditionalResponseCache()
        sharedConditionalCache = (key: key, cache: cache)
        return cache
    }

    private func client(credential: String) throws -> AidenRemoteClient {
        let key = clientKey
        if let cachedClient, cachedClient.key == key {
            return cachedClient.client
        }
        let client = try clientFactory(installation, credential)
        client.attachConditionalResponseCache(conditionalCache(for: key))
        cachedClient = CachedClient(key: key, client: client)
        return client
    }

    private func probeClient(credential: String) throws -> AidenRemoteClient {
        let key = clientKey
        if let cachedProbeClient, cachedProbeClient.key == key {
            return cachedProbeClient.client
        }
        let client = try probeClientFactory(installation, credential)
        client.attachConditionalResponseCache(conditionalCache(for: key))
        cachedProbeClient = CachedClient(key: key, client: client)
        return client
    }

    private func load(
        using client: AidenRemoteClient,
        attempt: Int,
        over route: ConnectRoute,
        errorReporting: ErrorReporting
    ) async throws {
        async let serverRequest = client.server()
        async let workspaceRequest = client.workspaces()
        let (server, workspaces) = try await (serverRequest, workspaceRequest)
        guard server.instanceId == instanceId else {
            throw AidenRemoteContractError.invalidPairingExchange
        }
        guard isCurrent(attempt: attempt) else { return }
        try delegate?.hostConnection(self, didReceive: server)
        guard lifecycle.markConnected(attempt: attempt) else { return }
        self.server = server
        applyWorkspaceSnapshot(workspaces)
        await refreshDeviceIdentity(using: client, currentName: server.deviceName)
        guard await negotiateProgressCapabilitiesIfNeeded(
            server: server,
            client: client,
            attempt: attempt,
            over: route,
            errorReporting: errorReporting
        ) else { return }
        guard await negotiateAdvertisedCapabilitiesIfNeeded(
            client: client,
            attempt: attempt,
            over: route,
            errorReporting: errorReporting
        ) else { return }
    }

    /// Shows the last saved workspace list while the connection comes up, so
    /// Home doesn't sit empty until the machine answers.
    private func seedSavedWorkspaces(attempt: Int) async {
        guard workspaces.isEmpty,
              let saved = await delegate?.hostConnectionSavedWorkspaces(self),
              isCurrent(attempt: attempt),
              workspaces.isEmpty else { return }
        // Not a live snapshot, so the workspace revision stays put and archive
        // pruning waits for the Mac's own answer.
        confirmedWorkspaces = saved
        workspaces = Self.overlaying(workspaceEdits, on: saved)
    }

    /// Opt-ins a Mac older than their revision may refuse by name, grouped in
    /// fallback order after the progress batch: `bot:handoffs` (revision 37),
    /// with `bot:handoff-notes` (revision 40) and `bot:handoff-on-mac`
    /// (revision 43), `schedule:cards` (revision 39), `bot:images` (revision
    /// 45), `bot:issues` (revision 42), `chat:jobs` (revision 49),
    /// `attachments:raw` (revision 50), `chat:new-worktree` (revision 53),
    /// `chat:continue-in-new-chat` (revision 64), `stream:snapshot-reasons`
    /// (revision 65), `bot:needs-you` (revision 68), `chat:agent-slider`
    /// (revision 70), `bot:last-active` and `bot:memory-text` (revision 71),
    /// continuity watches, Open work, routine models and peers (revision 59),
    /// messaging, access requests, plans and allowed lists (revisions 54–57),
    /// the five revision-61 Bot UX opt-ins, `approval:plain-words` (revision
    /// 69), `live:voice` (revision 72), and `inbox:events` /
    /// `runs:prompt-snapshot` (revision 73). Advertised groups are negotiated
    /// together in one batched request by `negotiateAdvertisedCapabilitiesIfNeeded`,
    /// falling back to one call per group if the host rejects the batch.
    static let capabilitiesAskedForAlone: [[AidenRemoteCapability]] = [
        [.botHandoffs, .botHandoffNotes, .botHandoffOnMac],
        [.scheduleCards],
        [.botImages],
        [.botIssues],
        [.chatJobs],
        [.attachmentsRaw],
        [.chatNewWorktree],
        [.chatContinueInNewChat],
        [.streamSnapshotReasons],
        [.botNeedsYou],
        [.chatAgentSlider],
        [.botLastActive],
        [.botMemoryText],
        [.botWatches],
        [.botOpenWork],
        [.botRoutineModels],
        [.botPeers],
        [.botMessaging],
        [.botAccessRequests],
        [.botPlans],
        [.botAllowed],
        [.approvalCards],
        [.approvalsSettings],
        [.botSettingsChanges],
        [.botSuggestions],
        [.botTemplates],
        [.approvalPlainWords],
        [.liveVoice],
        [.agentsWorktrees],
        [.agentsBackgroundV1],
        [.agentsControlV1],
        [.agentsQuestionsV1],
        [.agentsAcceptanceV1],
        [.agentsCustomV1],
        [.agentsUsageV1],
        [.agentsWatchdogV1],
        [.agentsWorkflowsV1],
        [.inboxEvents],
        [.runsPromptSnapshot],
        [.appProposalsRead],
    ]

    /// Intersects `capabilitiesAskedForAlone` against `server.serverCapabilities`
    /// and negotiates all missing advertised opt-ins in a single batched
    /// `POST /device/capabilities` + `GET /server` confirmation (splitting only
    /// if the serialized payload would exceed 960 UTF-8 bytes). If a host
    /// refuses a batch with a non-revocation HTTP 400, 403, or 404, falls back
    /// to per-group calls so one rejected name never costs any other grant.
    @discardableResult
    func negotiateAdvertisedCapabilitiesIfNeeded(
        client: AidenRemoteClient,
        attempt: Int,
        over route: ConnectRoute = .interactive,
        errorReporting: ErrorReporting = .all
    ) async -> Bool {
        guard isCurrent(attempt: attempt),
              let server = self.server, server.instanceId == instanceId,
              let serverCaps = server.serverCapabilities, !serverCaps.isEmpty,
              let installation = savedInstallation else {
            return true
        }
        var eligibleGroups: [(group: [AidenRemoteCapability], missing: [AidenRemoteCapability])] = []
        var seen = Set<AidenRemoteCapability>()
        var batchedMissing: [AidenRemoteCapability] = []
        for group in Self.capabilitiesAskedForAlone {
            guard let first = group.first, serverCaps.contains(first) else { continue }
            let missing = group.filter { serverCaps.contains($0) && !installation.hasNegotiatedAccess(to: $0) }
            guard !missing.isEmpty else { continue }
            var uniqueMissing: [AidenRemoteCapability] = []
            for cap in missing where seen.insert(cap).inserted {
                uniqueMissing.append(cap)
                batchedMissing.append(cap)
            }
            if !uniqueMissing.isEmpty {
                eligibleGroups.append((group: group, missing: uniqueMissing))
            }
        }
        guard !batchedMissing.isEmpty else { return true }
        if eligibleGroups.count == 1 {
            return await negotiateCapabilityAloneIfNeeded(
                eligibleGroups[0].group,
                client: client,
                attempt: attempt,
                over: route,
                errorReporting: errorReporting
            )
        }
        let chunks = AidenRemoteCapability.chunkForDeviceCapabilitiesRequest(batchedMissing)
        for chunk in chunks {
            let chunkSet = Set(chunk)
            // Keep fallback groups inside this chunk so a grouped capability is
            // never re-sent in another chunk's fallback pass.
            let chunkGroups: [[AidenRemoteCapability]] = eligibleGroups.compactMap { entry in
                let inChunk = entry.group.filter(chunkSet.contains)
                return inChunk.isEmpty ? nil : inChunk
            }
            let negotiatedCapabilities: [AidenRemoteCapability]
            let refreshedServer: AidenServer
            do {
                negotiatedCapabilities = try await client.updateDeviceCapabilities(accepts: chunk)
                guard isCurrent(attempt: attempt) else { return true }
                refreshedServer = try await client.server()
                guard isCurrent(attempt: attempt) else { return true }
            } catch let error where aidenIsCancellation(error) {
                return true
            } catch let error as AidenRemoteClientError where error.isCredentialRevoked {
                await handleRevocationDuringNegotiation(error, attempt: attempt, over: route)
                return false
            } catch let error as AidenRemoteClientError {
                if case .invalidResponse = error {
                    await record(error, over: route, recordsFailureState: false, errorReporting: errorReporting)
                    return false
                }
                // A refusal or unexpected server error must not drop the other
                // advertised groups: fall back per group (the old sequential shape).
                if chunkGroups.count == 1, Set(chunkGroups[0]) == chunkSet { continue }
                for group in chunkGroups {
                    guard await negotiateCapabilityAloneIfNeeded(
                        group,
                        client: client,
                        attempt: attempt,
                        over: route,
                        errorReporting: errorReporting
                    ) else {
                        return false
                    }
                }
                continue
            } catch {
                // Transport failure or timeout: isolate the failure per group.
                if chunkGroups.count == 1, Set(chunkGroups[0]) == chunkSet { continue }
                for group in chunkGroups {
                    guard await negotiateCapabilityAloneIfNeeded(
                        group,
                        client: client,
                        attempt: attempt,
                        over: route,
                        errorReporting: errorReporting
                    ) else {
                        return false
                    }
                }
                continue
            }

            guard refreshedServer.instanceId == instanceId else {
                await record(
                    AidenRemoteContractError.invalidPairingExchange,
                    over: route,
                    fromConnectAttempt: true,
                    errorReporting: errorReporting
                )
                return false
            }
            self.server = refreshedServer
            do {
                try delegate?.hostConnection(self, didNegotiate: negotiatedCapabilities, confirmedBy: refreshedServer)
            } catch {
                await record(error, over: route, recordsFailureState: false, errorReporting: errorReporting)
                return false
            }
        }
        return true
    }

    /// Negotiates a single opt-in group when it is the only missing advertised
    /// group or as the per-group fallback if a batched negotiation is refused.
    /// Only capabilities listed in `serverCapabilities` are requested, and the
    /// rest of a group (such as `bot:handoff-notes`) joins its primary opt-in
    /// only while the Mac offers both. A refusal leaves earlier grants intact.
    private func negotiateCapabilityAloneIfNeeded(
        _ capabilities: [AidenRemoteCapability],
        client: AidenRemoteClient,
        attempt: Int,
        over route: ConnectRoute,
        errorReporting: ErrorReporting = .all
    ) async -> Bool {
        guard isCurrent(attempt: attempt),
              let server = self.server, server.instanceId == instanceId,
              let first = capabilities.first, server.serverCapabilities?.contains(first) == true,
              let installation = savedInstallation else {
            return true
        }
        let missing = capabilities.filter {
            server.serverCapabilities?.contains($0) == true && !installation.hasNegotiatedAccess(to: $0)
        }
        guard !missing.isEmpty else { return true }
        let negotiatedCapabilities: [AidenRemoteCapability]
        let refreshedServer: AidenServer
        do {
            negotiatedCapabilities = try await client.updateDeviceCapabilities(accepts: missing)
            guard isCurrent(attempt: attempt) else { return true }
            refreshedServer = try await client.server()
            guard isCurrent(attempt: attempt) else { return true }
        } catch let error where aidenIsCancellation(error) {
            return true
        } catch let error as AidenRemoteClientError where error.isCredentialRevoked {
            await handleRevocationDuringNegotiation(error, attempt: attempt, over: route)
            return false
        } catch let error as AidenRemoteClientError {
            if case .invalidResponse = error {
                await record(error, over: route, recordsFailureState: false, errorReporting: errorReporting)
                return false
            }
            // A Mac without the route, or a refusal (400, 403, or 404), keeps the
            // grants the device already has: hand-offs stay on the Mac, and
            // scheduled-task approvals keep the summary card.
            return true
        } catch {
            await handleRevocationDuringNegotiation(error, attempt: attempt, over: route)
            return true
        }
        guard refreshedServer.instanceId == instanceId else {
            // Another instance answered: stop, as the first check does.
            await record(
                AidenRemoteContractError.invalidPairingExchange,
                over: route,
                fromConnectAttempt: true,
                errorReporting: errorReporting
            )
            return false
        }
        self.server = refreshedServer
        do {
            try delegate?.hostConnection(self, didNegotiate: negotiatedCapabilities, confirmedBy: refreshedServer)
        } catch {
            await record(error, over: route, recordsFailureState: false, errorReporting: errorReporting)
            return false
        }
        return true
    }

    private func handleRevocationDuringNegotiation(_ error: Error, attempt: Int, over route: ConnectRoute) async {
        guard isCurrent(attempt: attempt),
              let clientError = error as? AidenRemoteClientError,
              clientError.isCredentialRevoked else { return }
        await record(error, over: route, fromConnectAttempt: true)
    }

    private func refreshDeviceIdentity(
        using client: AidenRemoteClient,
        currentName: String?
    ) async {
        let name = AidenRemoteCoordinator.deviceName
        guard let currentName, currentName != name else { return }
        // Older Macs do not expose this additive route. A failed label refresh
        // must never make a valid authenticated connection fail.
        try? await client.updateDeviceIdentity(name: name)
    }
}

/// One unanswered Workspace Settings edit: the fields it changes, and nil for
/// the rest.
struct AidenWorkspaceEdit: Equatable, Sendable {
    let version: Int
    var name: String?
    var permission: AidenWorkspacePermission?
    var memoryEnabled: Bool?
}
