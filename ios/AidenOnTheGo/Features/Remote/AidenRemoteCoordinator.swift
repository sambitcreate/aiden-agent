import Foundation
import Observation
import UIKit

struct AidenConnectionIssue: Equatable {
    let title: String
    let message: String
    let canRetry: Bool
    /// Offers Pair again, because the computer no longer knows this device
    /// although the saved installation is kept.
    var pairAgain = false
    /// The computer, or the network, can't be reached for now: nothing to mend
    /// here, only to try again.
    var isOutOfReach = false

    static func classify(_ error: Error) -> Self {
        let url = error as? URLError
        if error is AidenServerTrustError || [.serverCertificateHasBadDate, .serverCertificateUntrusted, .serverCertificateHasUnknownRoot, .serverCertificateNotYetValid, .secureConnectionFailed].contains(url?.code) {
            return Self(title: "Verify this computer", message: "The saved computer's secure identity could not be verified. Check it in Aiden Agent on that computer and pair again if its identity changed.", canRetry: false)
        }
        if url?.code == .notConnectedToInternet || url?.code == .dataNotAllowed {
            return Self(title: "Waiting for network", message: "Connect this device to Wi-Fi or cellular data, then retry. Saved conversations remain available.", canRetry: true, isOutOfReach: true)
        }
        if error is AidenRemoteContractError || error is DecodingError {
            return Self(title: "Update required", message: "The computer returned data this app cannot use. Update Aiden on both devices, then retry.", canRetry: true)
        }
        if let remote = error as? AidenRemoteClientError {
            switch remote {
            case .missingCredential, .missingTrustConfiguration:
                return Self(title: "Pairing required", message: "Open Connections on the computer and pair this device again.", canRetry: false)
            case .server(401, let body) where body.code.rawValue == "authentication_required":
                // The computer forgot this device: retrying can't succeed.
                return Self(title: "Pairing required", message: "Open Connections on the computer and pair this device again.", canRetry: false, pairAgain: true)
            case .server(_, let body) where body.code.rawValue == "unsupported_protocol" || body.code.rawValue == "client_upgrade_required":
                return Self(title: "Update required", message: "Update Aiden on both devices, then retry.", canRetry: true)
            default: break
            }
        }
        return Self(title: "Computer unavailable", message: "Check that Aiden is running on the computer and that both devices can reach the same network or Tailscale. Retry when it is available.", canRetry: true, isOutOfReach: true)
    }
}

struct AidenClientDeviceIdentity {
    static func displayName(
        userAssignedName: String,
        hostName: String,
        deviceType: AidenDeviceType,
        vendorIdentifier: UUID?
    ) -> String {
        if let name = usableName(userAssignedName, stripsLocalSuffix: false) {
            return name
        }
        if let name = usableName(hostName, stripsLocalSuffix: true) {
            return name
        }

        let kind = deviceType == .ipad ? "iPad" : "iPhone"
        if let vendorIdentifier {
            let suffix = vendorIdentifier.uuidString
                .filter { $0.isHexDigit }
                .prefix(6)
                .uppercased()
            if !suffix.isEmpty {
                return "\(kind) · \(suffix)"
            }
        }
        return "\(kind) for Aiden"
    }

    private static func usableName(
        _ value: String,
        stripsLocalSuffix: Bool
    ) -> String? {
        var normalized = value
            .split(whereSeparator: { $0.isWhitespace })
            .joined(separator: " ")
        if stripsLocalSuffix {
            normalized = normalized.replacingOccurrences(
                of: #"\.local\.?$"#,
                with: "",
                options: [.regularExpression, .caseInsensitive]
            )
        }
        normalized = normalized.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !normalized.isEmpty,
              !normalized.unicodeScalars.contains(where: { scalar in
                  scalar.properties.generalCategory == .control
                      || scalar.properties.generalCategory == .format
              }) else { return nil }

        let genericKey = normalized.lowercased().filter { $0.isLetter || $0.isNumber }
        guard ![
            "iphone", "ipad", "aidenonthego", "localhost", "localhostlocaldomain"
        ].contains(genericKey), UUID(uuidString: normalized) == nil else { return nil }
        return String(normalized.prefix(80))
    }
}

actor AidenInstallationDataGate {
    private var held = false
    private var waiters: [CheckedContinuation<Void, Never>] = []

    func acquire() async {
        if !held {
            held = true
            return
        }
        await withCheckedContinuation { continuation in
            waiters.append(continuation)
        }
    }

    func release() {
        if waiters.isEmpty {
            held = false
        } else {
            waiters.removeFirst().resume()
        }
    }
}

enum AidenRemoteConnectionState: Equatable {
    case needsPairing
    case connecting
    case connected
    case offline(message: String)
}

enum AidenPairingAttemptResult: Equatable {
    case succeeded
    case cancelled
    case failed
}

enum AidenRemoteMutationOutcome<Value> {
    case success(Value)
    case failure
    case cancelled
    case stale
    case busy

    var value: Value? {
        guard case .success(let value) = self else { return nil }
        return value
    }

    var isDefinitiveFailure: Bool {
        if case .failure = self { return true }
        return false
    }
}

@MainActor
@Observable
final class AidenRemoteCoordinator {
    let botMessaging = AidenBotMessagingModel()
    typealias ClientFactory = (AidenInstallation, String) throws -> AidenRemoteClient

    /// Connect checks and Inbox polling give up rather than wait for a network.
    static let probeClientFactory: ClientFactory = {
        try AidenRemoteClient(
            installation: $0,
            credential: $1,
            waitsForConnectivity: false,
            requestTimeout: AidenHostConnectScheduler.probeTimeout
        )
    }

    let installationStore: AidenInstallationStore
    let haptics: any AidenHapticEmitting
    /// The phone-local machine names, symbols and colours. A machine that leaves takes its entry with it.
    let machinePreferences: AidenMachinePreferencesStore
    private let clientFactory: ClientFactory
    /// One connection per paired machine, the selected one included.
    let hosts: AidenHostRegistry
    private var selection: Selection
    /// The registry's entry for the selected machine, nil only when none is
    /// selected.
    var selectedConnection: AidenHostConnection? {
        switch selection {
        case .none: nil
        case .machine(let connection): connection
        }
    }
    var connectionIssue: AidenConnectionIssue? {
        switch selection {
        case .none(let shown): shown.connectionIssue
        case .machine(let connection): connection.connectionIssue
        }
    }
    var connectionState: AidenRemoteConnectionState {
        switch selection {
        case .none(let shown): shown.connectionState
        case .machine(let connection): connection.connectionState
        }
    }
    private(set) var server: AidenServer? {
        get { selectedConnection?.server }
        set { selectedConnection?.adopt(server: newValue) }
    }
    /// The Mac's feature tokens: this connection's `/server` answer, else what
    /// the active pairing saved from its last answer, else nil for a pairing
    /// that never heard `/server`. Gates read this so a cold or connecting open
    /// behaves like the last connected one instead of falling to legacy paths.
    var knownServerFeatures: [String]? {
        if let server { return server.features }
        let saved = installationStore.activeInstallation?.serverFeatures ?? []
        return saved.isEmpty ? nil : saved
    }
    /// `knownServerFeatures`, for one machine rather than the selected one.
    func knownServerFeatures(of instanceId: String) -> [String]? {
        guard let connection = hosts.connection(for: instanceId) else { return nil }
        if let server = connection.server { return server.features }
        let saved = connection.installation.serverFeatures
        return saved.isEmpty ? nil : saved
    }
    private(set) var workspaces: [AidenWorkspace] {
        get { selectedConnection?.workspaces ?? [] }
        set { selectedConnection?.adopt(workspaces: newValue) }
    }
    private(set) var workspaceSnapshotRevision = 0
    private(set) var isMutating = false
    /// Each workspace's queue of Workspace Settings saves, keyed by machine,
    /// pairing and workspace.
    @ObservationIgnored private var workspaceSaveLanes: [String: AidenWorkspaceSaveLane] = [:]
    /// A quiet note on each workspace whose save the machine refused. It stays
    /// until the person dismisses it; a later save doesn't clear it.
    private(set) var workspaceSaveNotices: [AidenHostObjectID: String] = [:]
    /// Workspaces whose Remove is queued or on its way, shown as pending.
    private(set) var workspacesBeingRemoved: Set<AidenHostObjectID> = []
    var presentedError: String?
    let workspaceArchiveStore: AidenWorkspaceArchiveStore
    let chatCache: AidenChatCache
    let readSnapshotCache: AidenReadSnapshotCache
    private let chatDraftStore: AidenChatDraftStore
    private let scheduledTaskCache: AidenScheduledTaskCache
    private let workspaceEnvironmentCache: AidenWorkspaceEnvironmentCache
    private let installationDataGate = AidenInstallationDataGate()
    private var pendingManagedWorktreeDeletionKeys: [String: UUID] = [:]
    /// The views showing each machine's data. A revoked machine keeps its data
    /// until its entry here empties.
    @ObservationIgnored private var onScreenViews: [String: Set<ObjectIdentifier>] = [:]
    private var connectionGeneration: Int {
        selectedConnection?.connectionGeneration ?? 0
    }
    private var activationGeneration: Int? {
        selectedConnection?.generation
    }

    private enum Selection {
        /// No machine, with what the app shows meanwhile.
        case none(NoSelection)
        case machine(AidenHostConnection)
    }

    private struct NoSelection {
        var connectionState: AidenRemoteConnectionState
        var connectionIssue: AidenConnectionIssue?
    }

    init(haptics: (any AidenHapticEmitting)? = nil) {
        let installationStore = AidenInstallationStore()
        self.installationStore = installationStore
        machinePreferences = .shared
        self.haptics = haptics ?? AidenHapticCenter()
        workspaceArchiveStore = AidenWorkspaceArchiveStore()
        chatCache = .shared
        readSnapshotCache = .shared
        chatDraftStore = .shared
        scheduledTaskCache = .shared
        workspaceEnvironmentCache = .shared
        let clientFactory: ClientFactory = { try AidenRemoteClient(installation: $0, credential: $1) }
        self.clientFactory = clientFactory
        hosts = Self.makeHosts(
            installationStore: installationStore,
            clientFactory: clientFactory,
            probeClientFactory: Self.probeClientFactory
        )
        selection = .none(.init(connectionState: installationStore.activeInstallation == nil ? .needsPairing : .connecting))
        hosts.delegate = self
        syncSelectedConnection()
    }

    /// `probeClientFactory` defaults to `clientFactory`, so a test's one fake
    /// transport carries both.
    init(
        installationStore: AidenInstallationStore,
        workspaceArchiveStore: AidenWorkspaceArchiveStore? = nil,
        chatCache: AidenChatCache = .shared,
        readSnapshotCache: AidenReadSnapshotCache = .shared,
        chatDraftStore: AidenChatDraftStore = .shared,
        scheduledTaskCache: AidenScheduledTaskCache = .shared,
        workspaceEnvironmentCache: AidenWorkspaceEnvironmentCache = .shared,
        haptics: (any AidenHapticEmitting)? = nil,
        machinePreferences: AidenMachinePreferencesStore = .shared,
        clientFactory: @escaping ClientFactory = { try AidenRemoteClient(installation: $0, credential: $1) },
        probeClientFactory: ClientFactory? = nil
    ) {
        self.installationStore = installationStore
        self.machinePreferences = machinePreferences
        self.haptics = haptics ?? AidenHapticCenter()
        self.workspaceArchiveStore = workspaceArchiveStore ?? AidenWorkspaceArchiveStore()
        self.chatCache = chatCache
        self.readSnapshotCache = readSnapshotCache
        self.chatDraftStore = chatDraftStore
        self.scheduledTaskCache = scheduledTaskCache
        self.workspaceEnvironmentCache = workspaceEnvironmentCache
        self.clientFactory = clientFactory
        hosts = Self.makeHosts(
            installationStore: installationStore,
            clientFactory: clientFactory,
            probeClientFactory: probeClientFactory ?? clientFactory
        )
        selection = .none(.init(connectionState: installationStore.activeInstallation == nil ? .needsPairing : .connecting))
        hosts.delegate = self
        syncSelectedConnection()
    }

    func start() async {
        await chatDraftStore.migrateExistingStorage()
        guard installationStore.activeInstallation != nil else {
            syncSelectedConnection()
            advanceConnectionGeneration()
            askForPairing()
            updateIntentCatalog(for: nil)
            return
        }
        await connectActiveInstallation(errorReporting: .excludingOutOfReach)
    }

    func pair(qrPayload: String) async -> AidenPairingAttemptResult {
        await pair {
            let payload: AidenRemotePairing.PairingPayload
            do {
                payload = try AidenRemoteJSONDecoder.decodePairingPayload(from: Data(qrPayload.utf8))
            } catch let error as AidenPairingBootstrapError {
                throw error
            } catch {
                throw AidenPairingPayloadError.invalidKind
            }
            let exchange = try await AidenRemoteClient.pair(
                payload: payload,
                deviceName: Self.deviceName,
                deviceType: Self.deviceType,
                clientVersion: Self.clientVersion
            )
            return (payload, exchange)
        }
    }

    func pair(manualCode: String, endpoint: URL) async -> AidenPairingAttemptResult {
        await pair {
            let result = try await AidenRemoteClient.pair(
                manualCode: manualCode,
                endpoint: endpoint,
                deviceName: Self.deviceName,
                deviceType: Self.deviceType,
                clientVersion: Self.clientVersion
            )
            return (result.payload, result.exchange)
        }
    }

    func pair(
        exchanging exchange: () async throws -> (AidenRemotePairing.PairingPayload, AidenRemotePairing.PairingExchange)
    ) async -> AidenPairingAttemptResult {
        guard !isMutating else { return .failed }
        isMutating = true
        presentedError = nil
        defer { isMutating = false }

        var credentialIssued = false
        do {
            let (payload, exchange) = try await exchange()
            credentialIssued = true
            try await activatePairing(payload: payload, exchange: exchange)
            return .succeeded
        } catch {
            if installationStore.activeInstallation == nil { askForPairing() }
            // A connection that gives up by itself reports a cancel too, and
            // has nothing to say for it.
            let wasCancelled = Task.isCancelled || error is CancellationError
            if credentialIssued {
                presentedError = Self.pendingCredentialRecoveryMessage
            } else if !aidenIsCancellation(error), !wasCancelled {
                presentedError = error.localizedDescription
            }
            return wasCancelled ? .cancelled : .failed
        }
    }

    /// The selected machine has no credential to use, or no machine is selected.
    private func askForPairing() {
        switch selection {
        case .none(let shown):
            guard shown.connectionState != .needsPairing else { return }
            selection = .none(.init(connectionState: .needsPairing, connectionIssue: shown.connectionIssue))
        case .machine(let connection):
            connection.apply(.credentialMissing)
        }
    }

    func activatePairing(
        payload: AidenRemotePairing.PairingPayload,
        exchange: AidenRemotePairing.PairingExchange
    ) async throws {
        let temporaryName = exchange.displayName
            ?? payload.bootstrap.endpoint.host
            ?? String(localized: "Aiden Agent")
        let stagedInstallation = AidenInstallation(
            exchange: exchange,
            pairingTrust: payload.trust,
            name: temporaryName
        )
        let stagedClient = try clientFactory(stagedInstallation, exchange.credential)
        async let serverRequest = stagedClient.server()
        async let workspaceRequest = stagedClient.workspaces()
        let (validatedServer, validatedWorkspaces) = try await (serverRequest, workspaceRequest)
        guard validatedServer.instanceId == exchange.instanceId else {
            throw AidenRemoteContractError.invalidPairingExchange
        }
        try Task.checkCancellation()
        // A revoked connection never comes back, so a purge still waiting on its
        // views ends here and the new pairing gets a connection of its own.
        await completeRevokedPurge(instanceId: exchange.instanceId)?.value
        let previousDeviceId = installationStore.installations.first {
            $0.id == exchange.instanceId
        }?.deviceId
        let knownWorkspaceIds = defaultInstanceId == exchange.instanceId
            ? Set(workspaces.map(\.id))
            : []
        let installation = try installationStore.savePairing(
            exchange,
            trust: payload.trust,
            name: validatedServer.name,
            validatedServer: validatedServer,
            connectedAt: Date()
        )
        let connection = syncSelectedConnection()
        advanceActivationGeneration()
        connection?.advanceHostGeneration()
        cancelWorkspaceSaves(instanceId: installation.id)
        advanceConnectionGeneration()
        if let previousDeviceId, previousDeviceId != installation.deviceId {
            await purgeInstallationData(installation.id, knownWorkspaceIds: knownWorkspaceIds)
        }
        self.server = validatedServer
        applyWorkspaceSnapshot(validatedWorkspaces, instanceId: installation.id)
        connection?.apply(.answered)
        if let connection,
           await connection.negotiateProgressCapabilitiesIfNeeded(
               server: validatedServer,
               client: stagedClient,
               attempt: connectionGeneration
           ) {
            await connection.negotiateAdvertisedCapabilitiesIfNeeded(
                client: stagedClient,
                attempt: connectionGeneration
            )
        }
    }

    static var capabilitiesAskedForAlone: [[AidenRemoteCapability]] {
        AidenHostConnection.capabilitiesAskedForAlone
    }

    private static let pendingCredentialRecoveryMessage = String(localized:
        "Aiden created a pending device credential, but this iPhone could not finish saving it. Revoke the pending device in Aiden Agent, then create a new pairing code."
    )

    /// The app's own reconnect when it comes back in front. The banner over the
    /// shell says it failed; an alert would also close whatever sheet is open,
    /// with what the person typed in it.
    func reconnectActiveInstallation() async {
        await connectActiveInstallation(errorReporting: .none)
    }

    func connectActiveInstallation(errorReporting: AidenHostConnection.ErrorReporting = .all) async {
        guard let connection = syncSelectedConnection() else {
            advanceConnectionGeneration()
            askForPairing()
            server = nil
            workspaces = []
            updateIntentCatalog(for: nil)
            return
        }
        // Selecting a machine revoked in the background: its credential is dead,
        // so it takes the selected machine's path rather than a connect. One
        // held for its chat goes when that chat does, and not before.
        if connection.isPurgePending {
            guard !isHeldForItsChat(connection) else { return }
            await revokeSelectedConnectionAndConnectNext(connection)
            return
        }
        await connection.connect(errorReporting: errorReporting)
    }

    func switchInstallation(to installationId: String) async {
        _ = await switchInstallationOutcome(to: installationId)
    }

    func switchInstallationOutcome(to installationId: String) async -> AidenRemoteMutationOutcome<Void> {
        guard !isMutating else { return .busy }
        isMutating = true
        defer { isMutating = false }
        do {
            let previousInstallationId = defaultInstanceId
            try installationStore.setActive(installationId)
            syncSelectedConnection()
            if previousInstallationId != defaultInstanceId {
                advanceActivationGeneration()
            }
            // A machine that is already connected keeps what it holds. The
            // connect below still checks it. So does one with a purge pending:
            // the purge needs its workspaces to find the legacy cache files.
            if connectionState != .connected, selectedConnection?.isPurgePending != true {
                server = nil
                workspaces = []
            }
            updateIntentCatalog(for: nil)
            await connectActiveInstallation()
            guard defaultInstanceId == installationId else { return .stale }
            guard connectionState == .connected else { return .failure }
            return .success(())
        } catch let error where aidenIsCancellation(error) {
            return .cancelled
        } catch {
            presentedError = error.localizedDescription
            return .failure
        }
    }

    func removeInstallation(_ installationId: String) async {
        _ = await removeInstallationOutcome(installationId)
    }

    func removeInstallationOutcome(_ installationId: String) async -> AidenRemoteMutationOutcome<Void> {
        guard !isMutating else { return .busy }
        isMutating = true
        defer { isMutating = false }
        do {
            let wasSelected = defaultInstanceId == installationId
            let knownWorkspaceIds = Set(hosts.connection(for: installationId)?.workspaces.map(\.id) ?? [])
            try installationStore.remove(installationId)
            syncSelectedConnection()
            if wasSelected {
                advanceActivationGeneration()
                settleArrivingMachine()
            }
            await purgeInstallationData(installationId, knownWorkspaceIds: knownWorkspaceIds)
            updateIntentCatalog(for: installationId)
            // Forgetting another machine leaves the selected one alone.
            if wasSelected {
                await start()
            }
            guard !installationStore.installations.contains(where: { $0.id == installationId }) else {
                return .failure
            }
            return .success(())
        } catch let error where aidenIsCancellation(error) {
            return .cancelled
        } catch {
            presentedError = error.localizedDescription
            return .failure
        }
    }

    func refreshWorkspaces() async {
        guard let installationId = defaultInstanceId else {
            askForPairing()
            return
        }
        let client: AidenRemoteClient
        do {
            client = try activeClient()
        } catch AidenRemoteClientError.missingCredential {
            askForPairing()
            return
        } catch {
            // A failed read, such as the Keychain's, says nothing about the pairing.
            await handleConnectionError(error, installationId: installationId)
            return
        }
        let generation = connectionGeneration
        do {
            let refreshed = try await client.workspaces()
            guard isCurrentContext(installationId: installationId, generation: generation) else { return }
            applyWorkspaceSnapshot(refreshed, instanceId: installationId)
            selectedConnection?.apply(.answered)
        } catch let error where aidenIsCancellation(error) {
            // A cancelled read (a view that went away) says nothing about the connection.
            return
        } catch {
            guard isCurrentContext(installationId: installationId, generation: generation) else { return }
            await handleConnectionError(error, installationId: installationId)
        }
    }

    func createWorkspace(_ create: AidenWorkspaceCreate) async -> AidenWorkspace? {
        await createWorkspaceOutcome(create).value
    }

    func createWorkspaceOutcome(_ create: AidenWorkspaceCreate) async -> AidenRemoteMutationOutcome<AidenWorkspace> {
        await mutateOutcome { client in try await client.createWorkspace(create) }
    }

    func updateWorkspace(
        _ workspace: AidenWorkspace,
        name: String? = nil,
        permission: AidenWorkspacePermission? = nil,
        memoryEnabled: Bool? = nil
    ) async -> AidenWorkspace? {
        await updateWorkspaceOutcome(workspace, name: name, permission: permission, memoryEnabled: memoryEnabled).value
    }

    func updateWorkspaceOutcome(
        _ workspace: AidenWorkspace,
        name: String? = nil,
        permission: AidenWorkspacePermission? = nil,
        memoryEnabled: Bool? = nil
    ) async -> AidenRemoteMutationOutcome<AidenWorkspace> {
        guard !isMutating else { return .busy }
        isMutating = true
        presentedError = nil
        defer { isMutating = false }

        guard let installationId = defaultInstanceId else { return .stale }
        let generation = connectionGeneration
        let client: AidenRemoteClient
        do {
            client = try activeClient()
        } catch {
            await handleConnectionError(error, installationId: installationId)
            return aidenIsCancellation(error) ? .cancelled : .failure
        }

        var optimistic = workspace
        if let name { optimistic.name = name }
        if let permission { optimistic.permission = permission }
        if let memoryEnabled { optimistic.memoryEnabled = memoryEnabled }
        upsert(optimistic)

        do {
            let updated = try await client.updateWorkspace(
                id: workspace.id,
                revision: workspace.revision,
                patch: AidenWorkspacePatch(name: name, permission: permission, memoryEnabled: memoryEnabled)
            )
            guard isCurrentContext(installationId: installationId, generation: generation) else { return .stale }
            upsert(updated)
            return .success(updated)
        } catch let error where aidenIsCancellation(error) {
            guard isCurrentContext(installationId: installationId, generation: generation) else { return .stale }
            upsert(workspace)
            return .cancelled
        } catch {
            guard isCurrentContext(installationId: installationId, generation: generation) else { return .stale }
            if let canonical = try? await client.workspaces(),
               isCurrentContext(installationId: installationId, generation: generation) {
                applyWorkspaceSnapshot(canonical, instanceId: installationId)
                if let reconciled = canonical.first(where: { $0.id == workspace.id }),
                   (name == nil || reconciled.name == name),
                   (permission == nil || reconciled.permission == permission),
                   (memoryEnabled == nil || reconciled.memoryEnabled == memoryEnabled) {
                    return .success(reconciled)
                }
            } else {
                upsert(workspace)
            }
            await handleConnectionError(error, installationId: installationId)
            return .failure
        }
    }

    func removeWorkspace(_ workspace: AidenWorkspace) async -> Bool {
        if case .success = await removeWorkspaceOutcome(workspace) { return true }
        return false
    }

    func removeWorkspaceOutcome(_ workspace: AidenWorkspace) async -> AidenRemoteMutationOutcome<Void> {
        guard !isMutating else { return .busy }
        isMutating = true
        presentedError = nil
        defer { isMutating = false }

        guard let installationId = defaultInstanceId else { return .stale }
        let generation = connectionGeneration
        let client: AidenRemoteClient
        do {
            client = try activeClient()
        } catch {
            await handleConnectionError(error, installationId: installationId)
            return aidenIsCancellation(error) ? .cancelled : .failure
        }
        workspaces.removeAll { $0.id == workspace.id }
        updateIntentCatalog(for: installationId)
        persistWorkspaces()
        do {
            try await client.removeWorkspace(id: workspace.id, revision: workspace.revision)
            guard isCurrentContext(installationId: installationId, generation: generation) else { return .stale }
            // The desktop guarantees at least one registry workspace and may
            // seed a replacement when the last record is removed. Canonicalize
            // after the confirmed delete without rolling the delete back if
            // this follow-up read happens to fail.
            if let canonicalWorkspaces = try? await client.workspaces() {
                guard isCurrentContext(installationId: installationId, generation: generation) else { return .stale }
                applyWorkspaceSnapshot(canonicalWorkspaces, instanceId: installationId)
            }
            return .success(())
        } catch let error where aidenIsCancellation(error) {
            guard isCurrentContext(installationId: installationId, generation: generation) else { return .stale }
            upsert(workspace)
            return .cancelled
        } catch {
            guard isCurrentContext(installationId: installationId, generation: generation) else { return .stale }
            if let canonical = try? await client.workspaces(),
               isCurrentContext(installationId: installationId, generation: generation) {
                applyWorkspaceSnapshot(canonical, instanceId: installationId)
                if !canonical.contains(where: { $0.id == workspace.id }) {
                    return .success(())
                }
            } else {
                upsert(workspace)
            }
            await handleConnectionError(error, installationId: installationId)
            return .failure
        }
    }

    func removeManagedWorktreeOutcome(_ workspace: AidenWorkspace) async -> AidenRemoteMutationOutcome<Void> {
        guard workspace.isManagedWorktree else { return .failure }
        guard !isMutating else { return .busy }
        isMutating = true
        presentedError = nil
        defer { isMutating = false }

        guard let installationId = defaultInstanceId else { return .stale }
        let generation = connectionGeneration
        let client: AidenRemoteClient
        do {
            client = try activeClient()
        } catch {
            await handleConnectionError(error, installationId: installationId)
            return aidenIsCancellation(error) ? .cancelled : .failure
        }
        let scope = "\(installationId):\(workspace.id)"
        let key = pendingManagedWorktreeDeletionKeys[scope] ?? UUID()
        pendingManagedWorktreeDeletionKeys[scope] = key
        workspaces.removeAll { $0.id == workspace.id }
        updateIntentCatalog(for: defaultInstanceId)
        persistWorkspaces()
        do {
            _ = try await client.deleteManagedGitWorktree(
                workspaceId: workspace.id,
                revision: workspace.revision,
                idempotencyKey: key
            )
            guard isCurrentContext(installationId: installationId, generation: generation) else { return .stale }
            pendingManagedWorktreeDeletionKeys[scope] = nil
            return .success(())
        } catch let error where aidenIsCancellation(error) {
            guard isCurrentContext(installationId: installationId, generation: generation) else { return .stale }
            upsert(workspace)
            return .cancelled
        } catch {
            guard isCurrentContext(installationId: installationId, generation: generation) else { return .stale }
            if let canonical = try? await client.workspaces(),
               isCurrentContext(installationId: installationId, generation: generation) {
                applyWorkspaceSnapshot(canonical, instanceId: installationId)
                if !canonical.contains(where: { $0.id == workspace.id }) {
                    pendingManagedWorktreeDeletionKeys[scope] = nil
                    return .success(())
                }
            } else {
                upsert(workspace)
            }
            if !Self.isAmbiguousMutationError(error) {
                pendingManagedWorktreeDeletionKeys[scope] = nil
            }
            await handleConnectionError(error, installationId: installationId)
            return .failure
        }
    }

    // MARK: Workspace Settings, on the context it opened under

    /// Workspace Settings saves through the context it opened under. A `selected`
    /// context writes the selected machine and goes stale once the selection
    /// moves. An `owner` context writes its own machine while it's live. Either
    /// way a save never reaches another machine's workspace with the same id.
    func updateWorkspaceOutcome(
        _ workspace: AidenWorkspace,
        name: String? = nil,
        permission: AidenWorkspacePermission? = nil,
        memoryEnabled: Bool? = nil,
        on context: AidenRemoteRequestContext
    ) async -> AidenRemoteMutationOutcome<AidenWorkspace> {
        guard holds(context) else { return .stale }
        guard context.scope == .owner else {
            return await updateWorkspaceOutcome(workspace, name: name, permission: permission, memoryEnabled: memoryEnabled)
        }
        guard let save = enqueueWorkspaceSave(
            workspace,
            name: name,
            permission: permission,
            memoryEnabled: memoryEnabled,
            on: context
        ) else { return .stale }
        return await save.value
    }

    /// Shows an owner-context save at once and queues it behind this phone's
    /// earlier saves of the workspace, which go to the machine one at a time
    /// in the order they were made. Nil, with nothing sent, when the context
    /// no longer holds or the machine has removed the workspace.
    @discardableResult
    func enqueueWorkspaceSave(
        _ workspace: AidenWorkspace,
        name: String? = nil,
        permission: AidenWorkspacePermission? = nil,
        memoryEnabled: Bool? = nil,
        on context: AidenRemoteRequestContext
    ) -> Task<AidenRemoteMutationOutcome<AidenWorkspace>, Never>? {
        guard context.scope == .owner, holds(context),
              let connection = hosts.connection(for: context.instanceId),
              connection.confirmedWorkspaces.contains(where: { $0.id == workspace.id }) else { return nil }
        let lane = workspaceSaveLane(context, workspaceId: workspace.id)
        guard lane.removalStage.acceptsSaves else { return nil }
        let version = connection.addWorkspaceEdit(
            workspaceId: workspace.id,
            name: name,
            permission: permission,
            memoryEnabled: memoryEnabled
        )
        // A save nobody has sent yet takes this edit too, latest value winning,
        // unless the two were made against different copies of the workspace.
        if let waiting = lane.waiting, waiting.baseRevision == workspace.revision {
            if let name { waiting.name = name }
            if let permission { waiting.permission = permission }
            if let memoryEnabled { waiting.memoryEnabled = memoryEnabled }
            waiting.versions.insert(version)
            if let task = waiting.task { return task }
        }
        let save = AidenQueuedWorkspaceSave(
            context: context,
            workspaceId: workspace.id,
            baseRevision: workspace.revision,
            name: name,
            permission: permission,
            memoryEnabled: memoryEnabled,
            versions: [version]
        )
        let previous = lane.tail
        // The sheet closes at once, so the person may leave the app while the
        // save waits its turn or is on its way.
        let backgroundTime = AidenBackgroundTime(named: "Workspace save")
        let task = Task { @MainActor [weak self] () -> AidenRemoteMutationOutcome<AidenWorkspace> in
            defer { backgroundTime.end() }
            _ = await previous?.value
            if lane.waiting === save { lane.waiting = nil }
            guard let self else { return .stale }
            let outcome = await self.sendWorkspaceSave(save, lane: lane)
            lane.tasks.removeAll { $0 == save.task }
            return outcome
        }
        save.task = task
        lane.waiting = save
        lane.tail = Task { _ = await task.value }
        lane.tasks.append(task)
        return task
    }

    private func workspaceSaveLane(_ context: AidenRemoteRequestContext, workspaceId: String) -> AidenWorkspaceSaveLane {
        let key = Self.workspaceSaveLaneKey(context, workspaceId: workspaceId)
        if let lane = workspaceSaveLanes[key] { return lane }
        let lane = AidenWorkspaceSaveLane(workspaceId: workspaceId)
        workspaceSaveLanes[key] = lane
        return lane
    }

    /// Forgets the lanes of a machine's workspaces its confirmed list no longer
    /// has once nothing is queued in them, so a workspace the machine creates
    /// again under the same id starts a fresh lane.
    private func pruneWorkspaceSaveLanes(of connection: AidenHostConnection) {
        let prefix = "\(connection.instanceId.utf8.count):\(connection.instanceId):"
        let listed = Set(connection.confirmedWorkspaces.map(\.id))
        for (key, lane) in workspaceSaveLanes where key.hasPrefix(prefix)
            && !listed.contains(lane.workspaceId) && lane.isIdle {
            workspaceSaveLanes[key] = nil
        }
    }

    /// Sends one queued save and settles its edits: the machine's answer goes
    /// into the confirmed list, and a failure drops the edits, so the workspace
    /// falls back to what the machine last confirmed with any newer edits still
    /// on top, and leaves a notice on the workspace.
    private func sendWorkspaceSave(
        _ save: AidenQueuedWorkspaceSave,
        lane: AidenWorkspaceSaveLane
    ) async -> AidenRemoteMutationOutcome<AidenWorkspace> {
        let context = save.context
        guard let connection = hosts.connection(for: context.instanceId) else { return .stale }
        func settle(_ confirmed: AidenWorkspace? = nil, superseding revision: String? = nil) {
            connection.settleWorkspaceEdits(
                save.versions,
                workspaceId: save.workspaceId,
                confirmed: confirmed,
                superseding: revision
            )
        }
        guard !Task.isCancelled else {
            settle()
            return holds(context) ? .cancelled : .stale
        }
        guard holds(context), lane.removalStage.acceptsSaves, let client = try? remoteClient(for: context) else {
            settle()
            return .stale
        }
        // The copy the edit was made on, or the machine's answer to this
        // phone's own earlier save of it. A copy the computer changed since
        // keeps the old revision, so the machine refuses the edit instead of
        // writing it over that change.
        let revision: String
        if let confirmed = connection.confirmedWorkspaces.first(where: { $0.id == save.workspaceId }),
           confirmed.revision == save.baseRevision || lane.ownRevisions.contains(confirmed.revision) {
            revision = confirmed.revision
        } else {
            revision = save.baseRevision
        }
        do {
            let updated = try await client.updateWorkspace(
                id: save.workspaceId,
                revision: revision,
                patch: AidenWorkspacePatch(name: save.name, permission: save.permission, memoryEnabled: save.memoryEnabled)
            )
            lane.ownRevisions.append(updated.revision)
            guard holds(context) else { return .stale }
            settle(updated, superseding: revision)
            return .success(updated)
        } catch let error where aidenIsCancellation(error) {
            settle()
            return holds(context) ? .cancelled : .stale
        } catch {
            guard holds(context) else { return .stale }
            // A lost reply may hide a save that landed: the machine's own list says.
            if let canonical = try? await client.workspaces(), holds(context) {
                connection.applyWorkspaceSnapshot(canonical)
                if let reconciled = canonical.first(where: { $0.id == save.workspaceId }),
                   save.name == nil || reconciled.name == save.name,
                   save.permission == nil || reconciled.permission == save.permission,
                   save.memoryEnabled == nil || reconciled.memoryEnabled == save.memoryEnabled {
                    lane.ownRevisions.append(reconciled.revision)
                    settle(reconciled, superseding: revision)
                    return .success(reconciled)
                }
            }
            settle()
            if await !handleCredentialRevocation(error, context: context), holds(context) {
                let notice = Self.workspaceFailure(
                    String(localized: "Couldn’t save this workspace on \(machineName(of: context.instanceId))."),
                    error
                )
                workspaceSaveNotices[AidenHostObjectID(
                    instanceId: context.instanceId,
                    deviceId: context.deviceId,
                    objectId: save.workspaceId
                )] = notice
                haptics.play(.error)
                // The sheet has closed, so VoiceOver hears the notice it left.
                UIAccessibility.post(notification: .announcement, argument: notice)
            }
            return .failure
        }
    }

    /// Clears a failed save's notice once the person has read it.
    func dismissWorkspaceSaveNotice(_ id: AidenHostObjectID) {
        workspaceSaveNotices[id] = nil
    }

    /// Stops the queued saves and removals of a machine whose pairing changed
    /// or ended, and drops their notices, which name a pairing that's gone.
    private func cancelWorkspaceSaves(instanceId: String) {
        let prefix = "\(instanceId.utf8.count):\(instanceId):"
        for (key, lane) in workspaceSaveLanes where key.hasPrefix(prefix) {
            _ = lane.removalStage.handle(.pairingEnded)
            lane.tasks.forEach { $0.cancel() }
            lane.removal?.cancel()
            workspaceSaveLanes[key] = nil
        }
        workspaceSaveNotices = workspaceSaveNotices.filter { $0.key.instanceId != instanceId }
        workspacesBeingRemoved = workspacesBeingRemoved.filter { $0.instanceId != instanceId }
    }

    private static func workspaceSaveLaneKey(_ context: AidenRemoteRequestContext, workspaceId: String) -> String {
        "\(context.instanceId.utf8.count):\(context.instanceId):\(context.hostGeneration):\(workspaceId)"
    }

    /// Removes the workspace, or deletes a managed worktree, through the context
    /// Workspace Settings opened under (see `updateWorkspaceOutcome(_:on:)`).
    func removeWorkspaceOutcome(
        _ workspace: AidenWorkspace,
        on context: AidenRemoteRequestContext
    ) async -> AidenRemoteMutationOutcome<Void> {
        guard holds(context) else { return .stale }
        guard context.scope == .owner else {
            return workspace.isManagedWorktree
                ? await removeManagedWorktreeOutcome(workspace)
                : await removeWorkspaceOutcome(workspace)
        }
        guard let removal = enqueueWorkspaceRemoval(workspace, on: context) else { return .stale }
        return await removal.value
    }

    /// Hides the workspace at once and queues its removal behind this phone's
    /// saves of it; a save made while it waits queues behind it, so the
    /// machine never gets a save and the removal at once. A second Remove
    /// joins the first. A refusal shows the workspace again with a notice on
    /// it. Nil, with nothing sent, when the context no longer holds or the
    /// machine has already removed the workspace.
    @discardableResult
    func enqueueWorkspaceRemoval(
        _ workspace: AidenWorkspace,
        on context: AidenRemoteRequestContext
    ) -> Task<AidenRemoteMutationOutcome<Void>, Never>? {
        guard context.scope == .owner, holds(context),
              let connection = hosts.connection(for: context.instanceId) else { return nil }
        let lane = workspaceSaveLane(context, workspaceId: workspace.id)
        switch lane.removalStage.handle(.remove).first {
        case .queueRemoval: break
        case .joinRemoval: return lane.removal
        case .showWorkspace, .forgetLane, nil: return nil
        }
        let previous = lane.tail
        lane.waiting = nil
        let pending = AidenHostObjectID(instanceId: context.instanceId, deviceId: context.deviceId, objectId: workspace.id)
        workspacesBeingRemoved.insert(pending)
        workspaceSaveNotices[pending] = nil
        connection.hideWorkspace(workspace.id)
        // The person has left the workspace, so they may leave the app while
        // the removal waits its turn or is on its way.
        let backgroundTime = AidenBackgroundTime(named: "Workspace removal")
        let removal = Task { @MainActor [weak self] () -> AidenRemoteMutationOutcome<Void> in
            defer { backgroundTime.end() }
            _ = await previous?.value
            guard let self else { return .stale }
            let outcome = await self.sendWorkspaceRemoval(workspace, context: context, lane: lane)
            lane.removal = nil
            for effect in lane.removalStage.handle(.ended) {
                switch effect {
                case .showWorkspace:
                    self.workspacesBeingRemoved.remove(pending)
                    // The machine's own list decides whether a workspace with this id
                    // is back, and a refusal brings this one back.
                    connection.showWorkspace(workspace.id)
                case .forgetLane:
                    // Saves queued behind the removal still see it and are never sent,
                    // while a workspace the machine lists again under this id (it
                    // seeds a new "default" when its last one goes) gets a new lane.
                    let key = Self.workspaceSaveLaneKey(context, workspaceId: workspace.id)
                    if self.workspaceSaveLanes[key] === lane { self.workspaceSaveLanes[key] = nil }
                case .queueRemoval, .joinRemoval: break
                }
            }
            return outcome
        }
        lane.removal = removal
        lane.tail = Task { _ = await removal.value }
        return removal
    }

    /// Sends a queued removal against the revision this phone's saves left.
    private func sendWorkspaceRemoval(
        _ workspace: AidenWorkspace,
        context: AidenRemoteRequestContext,
        lane: AidenWorkspaceSaveLane
    ) async -> AidenRemoteMutationOutcome<Void> {
        guard !Task.isCancelled else { return holds(context) ? .cancelled : .stale }
        guard holds(context),
              let connection = hosts.connection(for: context.instanceId),
              let client = try? remoteClient(for: context) else { return .stale }
        let revision = connection.confirmedWorkspaces
            .first { $0.id == workspace.id && lane.ownRevisions.contains($0.revision) }?
            .revision ?? workspace.revision
        let scope = "\(context.instanceId):\(workspace.id)"
        do {
            if workspace.isManagedWorktree {
                let key = pendingManagedWorktreeDeletionKeys[scope] ?? UUID()
                pendingManagedWorktreeDeletionKeys[scope] = key
                _ = try await client.deleteManagedGitWorktree(
                    workspaceId: workspace.id,
                    revision: revision,
                    idempotencyKey: key
                )
                pendingManagedWorktreeDeletionKeys[scope] = nil
            } else {
                try await client.removeWorkspace(id: workspace.id, revision: revision)
            }
            _ = lane.removalStage.handle(.machineRemovedIt)
            guard holds(context) else { return .stale }
            // The machine may seed a replacement for its last workspace, so its own
            // list is read back. Without it only the copy this removal named goes
            // from the confirmed list: a replacement a list read installed in the
            // meantime has the same id under a new revision and stays. Other
            // workspaces' unanswered edits stay on top.
            let canonical = try? await client.workspaces()
            guard holds(context) else { return .stale }
            connection.applyWorkspaceSnapshot(canonical ?? connection.confirmedWorkspaces.filter {
                !($0.id == workspace.id && $0.revision == revision)
            })
            return .success(())
        } catch let error where aidenIsCancellation(error) {
            return holds(context) ? .cancelled : .stale
        } catch {
            guard holds(context) else { return .stale }
            if let canonical = try? await client.workspaces(), holds(context) {
                connection.applyWorkspaceSnapshot(canonical)
                if !canonical.contains(where: { $0.id == workspace.id }) {
                    pendingManagedWorktreeDeletionKeys[scope] = nil
                    _ = lane.removalStage.handle(.machineRemovedIt)
                    return .success(())
                }
            }
            if !Self.isAmbiguousMutationError(error) {
                pendingManagedWorktreeDeletionKeys[scope] = nil
            }
            if await !handleCredentialRevocation(error, context: context), holds(context) {
                let notice = Self.workspaceFailure(
                    String(localized: "Couldn’t remove this workspace from \(machineName(of: context.instanceId))."),
                    error
                )
                workspaceSaveNotices[AidenHostObjectID(
                    instanceId: context.instanceId,
                    deviceId: context.deviceId,
                    objectId: workspace.id
                )] = notice
                haptics.play(.error)
                // The person has left the workspace, so VoiceOver hears the
                // notice it shows again with.
                UIAccessibility.post(notification: .announcement, argument: notice)
            }
            return .failure
        }
    }

    /// A machine's name for a sentence about it.
    private func machineName(of instanceId: String) -> String {
        hosts.connection(for: instanceId)?.installation.name ?? String(localized: "its computer")
    }

    /// What went wrong on a machine other than the selected one, which the
    /// selected machine's own error handling never hears about.
    private static func workspaceFailure(_ summary: String, _ error: Error) -> String {
        let detail = error.localizedDescription.trimmingCharacters(in: .whitespacesAndNewlines)
        return detail.isEmpty ? summary : "\(summary) \(detail)"
    }

    private static func replacing(_ workspace: AidenWorkspace, in workspaces: [AidenWorkspace]) -> [AidenWorkspace] {
        (workspaces.filter { $0.id != workspace.id } + [workspace])
            .sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
    }

    func browserRoots(context: AidenRemoteRequestContext) async throws -> [AidenBrowserRoot] {
        try await remoteClient(for: context).browserRoots()
    }

    func browserChildren(
        context: AidenRemoteRequestContext,
        location: String,
        cursor: String? = nil
    ) async throws -> AidenBrowserPage {
        try await remoteClient(for: context).browserChildren(location: location, cursor: cursor)
    }

    func createSelectedFolderWorkspace(
        context: AidenRemoteRequestContext,
        location: String,
        name: String?
    ) async -> AidenWorkspace? {
        await createSelectedFolderWorkspaceOutcome(
            context: context,
            location: location,
            name: name
        ).value
    }

    func createSelectedFolderWorkspaceOutcome(
        context: AidenRemoteRequestContext,
        location: String,
        name: String?
    ) async -> AidenRemoteMutationOutcome<AidenWorkspace> {
        guard !isMutating else { return .busy }
        isMutating = true
        presentedError = nil
        defer { isMutating = false }
        guard isCurrent(context) else { return .stale }
        let installationId = context.instanceId
        do {
            let client = try remoteClient(for: context)
            let selection = try await client.createWorkspaceSelection(location: location)
            guard isCurrent(context) else { return .stale }
            guard selection.expiresAt > Date() else {
                throw AidenRemoteClientError.invalidResponse
            }
            let workspace = try await client.createWorkspace(
                .selectedFolder(selection: selection.selection, name: name)
            )
            guard isCurrent(context) else { return .stale }
            upsert(workspace)
            return .success(workspace)
        } catch let error where aidenIsCancellation(error) {
            guard isCurrent(context) else { return .stale }
            return .cancelled
        } catch {
            guard isCurrent(context) else { return .stale }
            await handleConnectionError(error, installationId: installationId)
            return .failure
        }
    }

    /// The machine new work starts on, and what the facade's selected-machine
    /// reads follow. Work a person aims elsewhere leaves it alone. It's saved in
    /// the same Keychain field as ever, so nothing migrates.
    var defaultInstanceId: String? {
        installationStore.activeInstallationId
    }

    /// Moves the default and nothing else. No machine is asked anything, a
    /// connected machine stays connected, and work on an owner context goes on.
    /// Work bound to the selection ends with it, as `isCurrent` has always said.
    /// A machine that isn't connected yet is the scheduler's to reach.
    @discardableResult
    func setDefaultMachine(_ instanceId: String) -> AidenRemoteMutationOutcome<Void> {
        guard !isMutating else { return .busy }
        guard hosts.connection(for: instanceId)?.isRevoked == false else { return .stale }
        guard defaultInstanceId != instanceId else { return .success(()) }
        do {
            try installationStore.setActive(instanceId)
        } catch {
            presentedError = error.localizedDescription
            return .failure
        }
        syncSelectedConnection(stoppingOutgoingConnect: false)
        advanceActivationGeneration()
        updateIntentCatalog(for: instanceId)
        return .success(())
    }

    func setDeviceArchivedWorkspaceIDs(_ workspaceIDs: Set<String>, for instanceId: String?) {
        guard let instanceId, !instanceId.isEmpty else { return }
        _ = workspaceIDs
        updateIntentCatalog(for: instanceId)
    }

    func remoteClient() throws -> AidenRemoteClient {
        try activeClient()
    }

    func requestContext(for instanceId: String? = nil) throws -> AidenRemoteRequestContext {
        guard let defaultInstanceId,
              instanceId == nil || instanceId == defaultInstanceId,
              let connection = syncSelectedConnection() else {
            throw AidenRemoteClientError.installationChanged
        }
        return try connection.requestContext()
    }

    /// A context for work that belongs to one paired machine, selected or not.
    /// It stays live while the selection moves. Asking starts no connection.
    func ownerContext(for instanceId: String) throws -> AidenRemoteRequestContext {
        syncSelectedConnection()
        guard let connection = hosts.connection(for: instanceId) else {
            throw AidenRemoteClientError.installationChanged
        }
        return try connection.requestContext(scope: .owner)
    }

    /// A `selected` context gets the selected machine's client and stops once
    /// the selection moves. An `owner` context gets its own machine's client
    /// while it is live. Asking starts no connection.
    func remoteClient(for context: AidenRemoteRequestContext) throws -> AidenRemoteClient {
        switch context.scope {
        case .selected:
            guard isCurrent(context) else {
                throw AidenRemoteClientError.installationChanged
            }
            return try activeClient()
        case .owner:
            syncSelectedConnection()
            guard isLive(context), let connection = hosts.connection(for: context.instanceId) else {
                throw AidenRemoteClientError.installationChanged
            }
            return try connection.client()
        }
    }

    func isCurrent(_ context: AidenRemoteRequestContext) -> Bool {
        defaultInstanceId == context.instanceId
            && activationGeneration == context.generation
            && isRetained(context)
    }

    /// True while the context's machine is still paired to the same device and
    /// its `hostGeneration` hasn't moved. The selection plays no part: a context
    /// stays live through A -> B -> A even though it stops being current.
    func isLive(_ context: AidenRemoteRequestContext) -> Bool {
        isRetained(context) && hosts.connection(for: context.instanceId)?.isLive(context) == true
    }

    /// True while work under `context` may go on, by the rule of its scope.
    func holds(_ context: AidenRemoteRequestContext) -> Bool {
        switch context.scope {
        case .selected: isCurrent(context)
        case .owner: isLive(context)
        }
    }

    func isRetained(_ context: AidenRemoteRequestContext) -> Bool {
        installationStore.installations.contains {
            $0.id == context.instanceId && $0.deviceId == context.deviceId
        }
    }

    func withRetainedInstallationData(
        for context: AidenRemoteRequestContext,
        operation: @MainActor () async -> Void
    ) async -> Bool {
        await installationDataGate.acquire()
        guard isRetained(context) else {
            await installationDataGate.release()
            return false
        }
        await operation()
        let retained = isRetained(context)
        if !retained {
            await purgeInstallationDataUnlocked(context.instanceId)
        }
        await installationDataGate.release()
        return retained
    }

    /// Bot feature calls use the remote client directly so their DTO state can
    /// stay feature-local. This keeps credential revocation on the same
    /// immediate purge path as coordinator-owned Workspace operations. A 401
    /// from any paired machine reaches that machine's own connection. A context
    /// from before a re-pairing is neither current nor live, so an old
    /// credential's answer can't end the new pairing. Revocation ends a context's
    /// lease, so a second 401 from a machine already revoked finds it neither
    /// too: it has nothing left to report, and its caller still has words to
    /// give back.
    func handleCredentialRevocation(
        _ error: Error,
        context: AidenRemoteRequestContext
    ) async -> Bool {
        guard let clientError = error as? AidenRemoteClientError,
              clientError.isCredentialRevoked,
              let connection = hosts.connection(for: context.instanceId) else { return false }
        guard isCurrent(context) || isLive(context) else {
            return connection.isRevoked && isRetained(context)
        }
        await connection.handleConnectionError(error)
        return true
    }

    /// True while the selected machine has revoked this phone and stays only for
    /// its chat on screen. The pairing screen waits, or it would take the chat away.
    var isHoldingRevokedChat: Bool {
        selectedConnection.map(isHeldForItsChat) == true
    }

    private func isHeldForItsChat(_ connection: AidenHostConnection) -> Bool {
        connection.isPurgePending && onScreenViews[connection.instanceId] != nil
    }

    /// Records that `view` is or isn't showing `instanceId`'s data. The last
    /// view leaving a revoked machine ends its wait for the purge.
    func setOnScreen(_ onScreen: Bool, view: AnyObject, instanceId: String) {
        if onScreen {
            onScreenViews[instanceId, default: []].insert(ObjectIdentifier(view))
            return
        }
        onScreenViews[instanceId]?.remove(ObjectIdentifier(view))
        guard onScreenViews[instanceId]?.isEmpty == true else { return }
        onScreenViews[instanceId] = nil
        completeRevokedPurge(instanceId: instanceId)
    }

    /// Removes a revoked machine and its cached data. The returned task is for
    /// a caller that needs to wait, and is nil when no purge is pending.
    @discardableResult
    func completeRevokedPurge(instanceId: String) -> Task<Void, Never>? {
        guard let connection = hosts.connection(for: instanceId), connection.isPurgePending else { return nil }
        connection.purgeStarted()
        return Task { await purgeRevokedMachine(connection) }
    }

    private func purgeRevokedMachine(_ connection: AidenHostConnection) async {
        guard !hostConnectionIsSelected(connection) else {
            await revokeSelectedConnectionAndConnectNext(connection)
            return
        }
        let installationId = connection.instanceId
        let knownWorkspaceIds = Set(connection.workspaces.map(\.id))
        try? installationStore.remove(installationId)
        syncSelectedConnection()
        await purgeInstallationData(installationId, knownWorkspaceIds: knownWorkspaceIds)
        updateIntentCatalog(for: installationId)
    }

    private func activeClient() throws -> AidenRemoteClient {
        guard let connection = syncSelectedConnection() else {
            throw AidenRemoteClientError.missingCredential
        }
        return try connection.client()
    }

    /// Matches the registry to the saved machines and follows the store's
    /// selection. Nothing the app shows moves on its own here: the callers clear
    /// and advance at the point they always have.
    @discardableResult
    private func syncSelectedConnection(stoppingOutgoingConnect: Bool = true) -> AidenHostConnection? {
        if installationStore.activeInstallation == nil, let outgoing = selectedConnection {
            selection = .none(.init(
                connectionState: outgoing.connectionState,
                connectionIssue: outgoing.connectionIssue
            ))
        }
        hosts.sync(with: installationStore.installations)
        let connection = installationStore.activeInstallationId.flatMap { hosts.connection(for: $0) }
        if let connection, selectedConnection !== connection {
            // An attempt the person was waiting on stops with the selection, so
            // its late answer can't land on a machine they have left.
            if stoppingOutgoingConnect { selectedConnection?.cancelConnect() }
            selection = .machine(connection)
        }
        return connection
    }

    private static func makeHosts(
        installationStore store: AidenInstallationStore,
        clientFactory: @escaping ClientFactory,
        probeClientFactory: @escaping ClientFactory
    ) -> AidenHostRegistry {
        AidenHostRegistry(
            credential: { instanceId in
                guard let saved = store.installations.first(where: { $0.id == instanceId }),
                      let credential = try store.credential(for: saved) else {
                    throw AidenRemoteClientError.missingCredential
                }
                return credential
            },
            clientFactory: clientFactory,
            probeClientFactory: probeClientFactory
        )
    }

    /// The selected machine's generation moves on arrival, so A -> B -> A can't
    /// make an old context current again.
    private func advanceActivationGeneration() {
        selectedConnection?.advanceGeneration()
    }

    private func advanceConnectionGeneration() {
        selectedConnection?.advanceConnectionGeneration()
    }

    /// The selection reached this machine because the one before it went, and
    /// a connect follows once that machine's data is purged. Until then a
    /// connected machine keeps showing its own data, and any other shows the
    /// connect it is about to get rather than a state left from earlier.
    private func settleArrivingMachine() {
        guard let selectedConnection else { return }
        selectedConnection.advanceConnectionGeneration()
        guard selectedConnection.connectionState != .connected else { return }
        // A machine revoked in the background still needs its workspaces: the
        // purge reads them to find the legacy cache files, as it does when the
        // selection switches to it.
        if !selectedConnection.isPurgePending {
            server = nil
            workspaces = []
        }
        selectedConnection.apply(.arrivedAfterRemoval)
    }

    private func mutateOutcome(
        operation: (AidenRemoteClient) async throws -> AidenWorkspace
    ) async -> AidenRemoteMutationOutcome<AidenWorkspace> {
        guard !isMutating else { return .busy }
        isMutating = true
        presentedError = nil
        defer { isMutating = false }
        guard let installationId = defaultInstanceId else { return .stale }
        let generation = connectionGeneration
        do {
            let client = try activeClient()
            let workspace = try await operation(client)
            guard isCurrentContext(installationId: installationId, generation: generation) else { return .stale }
            upsert(workspace)
            return .success(workspace)
        } catch let error where aidenIsCancellation(error) {
            guard isCurrentContext(installationId: installationId, generation: generation) else { return .stale }
            return .cancelled
        } catch {
            guard isCurrentContext(installationId: installationId, generation: generation) else { return .stale }
            await handleConnectionError(error, installationId: installationId)
            return .failure
        }
    }

    private func applyWorkspaceSnapshot(_ workspaces: [AidenWorkspace], instanceId: String) {
        guard defaultInstanceId == instanceId else { return }
        syncSelectedConnection()?.applyWorkspaceSnapshot(workspaces)
    }

    private func persistWorkspaces() {
        guard let instanceId = defaultInstanceId else { return }
        persistWorkspaces(selectedConnection?.confirmedWorkspaces ?? [], instanceId: instanceId)
    }

    private func persistWorkspaces(_ snapshot: [AidenWorkspace], instanceId: String) {
        let writeToken = chatCache.reserveChatWrite()
        let cache = chatCache
        Task { await cache.saveWorkspaces(snapshot, instanceId: instanceId, writeToken: writeToken) }
    }

    private func isCurrentContext(installationId: String, generation: Int) -> Bool {
        defaultInstanceId == installationId && connectionGeneration == generation
    }

    private func upsert(_ workspace: AidenWorkspace) {
        workspaces.removeAll { $0.id == workspace.id }
        workspaces.append(workspace)
        workspaces.sort { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
        updateIntentCatalog(for: defaultInstanceId)
        persistWorkspaces()
    }

    private func handleConnectionError(_ error: Error, installationId: String) async {
        guard installationId == defaultInstanceId,
              let connection = syncSelectedConnection() else { return }
        await connection.handleConnectionError(error)
    }

    private func purgeInstallationData(
        _ installationId: String,
        knownWorkspaceIds: Set<String> = []
    ) async {
        await installationDataGate.acquire()
        await purgeInstallationDataUnlocked(
            installationId,
            knownWorkspaceIds: knownWorkspaceIds
        )
        await installationDataGate.release()
    }

    private func purgeInstallationDataUnlocked(
        _ installationId: String,
        knownWorkspaceIds: Set<String> = []
    ) async {
        readSnapshotCache.invalidateFence(for: installationId)
        cancelWorkspaceSaves(instanceId: installationId)
        workspaceArchiveStore.purge(instanceID: installationId)
        AidenProductNavigationStore.shared.purge(instanceID: installationId)
        AidenAppNavigationStore().purge(instanceID: installationId)
        AidenDrawerPinsStore.shared.purge(instanceID: installationId)
        AidenChatForkPrefillHandoff.purge(instanceId: installationId)
        // Home never shows a forgotten machine's feed.
        AidenBotRoutineFeedReader.shared.forget(instanceId: installationId)
        await AidenBotCache.shared.purge(instanceId: installationId)
        await AidenChatDraftStore.shared.purge(instanceId: installationId)
        AidenBotWatchDraftStore.shared.purge(instanceID: installationId)
        AidenBotOpenWorkDraftStore.shared.purge(instanceID: installationId)
        AidenBotRoutineControlStore.shared.purge(instanceID: installationId)
        AidenBotPeerControlStore.shared.purge(instanceID: installationId)
        await AidenVisualDocumentCache.shared.purge(instanceId: installationId)
        AidenBotSessionCache.shared.purge(instanceId: installationId)
        await AidenBotOutboxStore.shared.purge(instanceId: installationId)
        AidenModelPreferenceStore.shared.purge(instanceID: installationId)
        // A machine that is still paired, such as one pairing again with a new device ID, keeps
        // the name, device and finish the person gave it.
        if !installationStore.installations.contains(where: { $0.id == installationId }) {
            machinePreferences.remove(installationId)
        }
        await chatCache.purge(instanceId: installationId)
        await readSnapshotCache.purge(instanceId: installationId)
        await scheduledTaskCache.purge(instanceId: installationId)
        await workspaceEnvironmentCache.purge(
            instanceId: installationId,
            knownWorkspaceIds: knownWorkspaceIds
        )
        await AidenRemoteLiveActivityManager.shared.endAll(forInstanceID: installationId)
    }

    private func updateIntentCatalog(for instanceId: String?) {
        let installations = installationStore.installations.map {
            AidenIntentInstallationRecord(id: $0.id, name: $0.name)
        }
        let cachedWorkspaces: [AidenIntentWorkspaceRecord]
        if let instanceId, instanceId == defaultInstanceId {
            let archivedWorkspaceIDs = workspaceArchiveStore.archivedWorkspaceIDs(for: instanceId)
            // Shortcuts see chats without a workspace as one Chats entry, as the sidebar does.
            let hiddenIDs = workspaces.filter(\.noWorkspace).map(\.id)
            cachedWorkspaces = AidenNoWorkspace.grouped(
                AidenNoWorkspace.unarchived(workspaces, archivedIDs: archivedWorkspaceIDs)
            ).map {
                AidenIntentWorkspaceRecord(
                    id: $0.id, instanceId: instanceId, name: $0.name,
                    groupedIDs: $0.noWorkspace ? hiddenIDs : nil
                )
            }
        } else {
            cachedWorkspaces = []
        }
        try? AidenIntentCatalogStore.shared.update(
            installations: installations,
            activeInstallationId: defaultInstanceId,
            workspaces: cachedWorkspaces,
            for: instanceId
        )
    }

    private static var deviceType: AidenDeviceType {
        UIDevice.current.userInterfaceIdiom == .pad ? .ipad : .iphone
    }

    static var deviceName: String {
        // Future iCloud sync should reconcile this user-visible label through
        // an account-scoped device record. Never reuse that cloud identity for
        // Remote authentication: deviceId and its credential stay Mac-specific.
        AidenClientDeviceIdentity.displayName(
            userAssignedName: UIDevice.current.name,
            hostName: ProcessInfo.processInfo.hostName,
            deviceType: deviceType,
            vendorIdentifier: UIDevice.current.identifierForVendor
        )
    }

    private static var clientVersion: String {
        let value = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String
        return String((value ?? "1.0").prefix(40))
    }

    static func isAmbiguousMutationError(_ error: Error) -> Bool {
        AidenRemoteFailureClassification.isAmbiguous(error, policy: .cachedRejectionLedger)
    }
}

extension AidenRemoteCoordinator: AidenHostConnectionDelegate {
    func hostConnectionIsSelected(_ connection: AidenHostConnection) -> Bool {
        connection === selectedConnection && connection.instanceId == defaultInstanceId
    }

    func hostConnectionSavedInstallation(_ connection: AidenHostConnection) -> AidenInstallation? {
        installationStore.installations.first { $0.id == connection.instanceId }
    }

    func hostConnectionSavedWorkspaces(_ connection: AidenHostConnection) async -> [AidenWorkspace]? {
        await chatCache.loadWorkspaces(instanceId: connection.instanceId)
    }

    func hostConnectionWillConnect(_ connection: AidenHostConnection) {
        guard hostConnectionIsSelected(connection) else { return }
        presentedError = nil
    }

    func hostConnection(_ connection: AidenHostConnection, didReceive server: AidenServer) throws {
        try installationStore.updateServer(server)
        syncSelectedConnection()
    }

    func hostConnection(
        _ connection: AidenHostConnection,
        didNegotiate capabilities: [AidenRemoteCapability],
        confirmedBy server: AidenServer
    ) throws {
        try installationStore.updateNegotiatedDeviceCapabilities(capabilities, confirmedBy: server)
        syncSelectedConnection()
    }

    func hostConnectionDidApplyWorkspaceSnapshot(_ connection: AidenHostConnection) {
        let instanceId = connection.instanceId
        // A hidden No workspace record can't be archived (the Chats group has no Unarchive), so
        // a flag an older build left on one is dropped here and every archive check agrees.
        // The confirmed list, so a workspace hidden while its removal waits
        // keeps its flag if the machine refuses.
        workspaceArchiveStore.prune(
            instanceID: instanceId,
            validWorkspaceIDs: Set(AidenNoWorkspace.choices(connection.confirmedWorkspaces).map(\.id))
        )
        pruneWorkspaceSaveLanes(of: connection)
        // The revision and the intent catalog describe the selected machine.
        if hostConnectionIsSelected(connection) {
            workspaceSnapshotRevision &+= 1
            updateIntentCatalog(for: instanceId)
        }
        // Only what the machine confirmed is saved, never an unanswered edit.
        persistWorkspaces(connection.confirmedWorkspaces, instanceId: instanceId)
    }

    func hostConnection(_ connection: AidenHostConnection, didFailWith error: Error) {
        guard hostConnectionIsSelected(connection) else { return }
        presentedError = error.localizedDescription
    }

    /// Reached from the revoked connection's own attempt, and from
    /// `handleConnectionError` when a request outside any attempt finds out. A
    /// probe holds a scheduler slot, so the next machine's connect runs beside
    /// that attempt rather than in it: ending the attempt, by timeout or by
    /// `backgrounded()`, can't leave the slot held, and the connect isn't cut
    /// short with it. An interactive attempt holds no slot, and its caller waits
    /// for the outcome.
    func hostConnectionWasRevoked(
        _ connection: AidenHostConnection,
        over route: AidenHostConnection.ConnectRoute
    ) async {
        // The selected machine is only the default for new work, so a chat of
        // its on screen gets what any machine's does. The selection moves on,
        // if there's anywhere to go, and the purge waits for that chat to leave.
        if onScreenViews[connection.instanceId] != nil {
            connection.markRevokedWithPurgePending()
            cancelWorkspaceSaves(instanceId: connection.instanceId)
            hostConnectionNeedsPairing(connection)
            return
        }
        guard route == .probe else {
            await revokeSelectedConnectionAndConnectNext(connection)
            return
        }
        let message = Self.revocationMessage
        switch await revokeSelectedConnection(connection) {
        case .notSelected:
            return
        case .needsPairing:
            presentedError = message
        case .connectNext:
            // The connect clears the error when it starts, so it is set once the
            // connect has ended, as it is on the awaiting path.
            Task {
                await connectActiveInstallation()
                presentedError = message
            }
        }
    }

    private static var revocationMessage: String {
        String(localized: "This device was revoked. Pair it with Aiden Agent again.")
    }

    private enum RevocationOutcome {
        case notSelected
        case needsPairing
        /// Another machine is selected and still needs its connect.
        case connectNext
    }

    /// Removes the selected machine's pairing and data.
    private func revokeSelectedConnection(_ connection: AidenHostConnection) async -> RevocationOutcome {
        // Everything below acts on the selected machine and the app-wide error.
        guard hostConnectionIsSelected(connection) else { return .notSelected }
        let installationId = connection.instanceId
        let previousInstallationId = defaultInstanceId
        let knownWorkspaceIds = previousInstallationId == installationId
            ? Set(workspaces.map(\.id))
            : []
        connection.purgeStarted()
        try? installationStore.remove(installationId)
        if !installationStore.installations.contains(where: { $0.id == installationId }) {
            connection.markRevoked()
            cancelWorkspaceSaves(instanceId: installationId)
        }
        syncSelectedConnection()
        let selectionMoved = previousInstallationId != defaultInstanceId
        if selectionMoved {
            advanceActivationGeneration()
            settleArrivingMachine()
        } else {
            advanceConnectionGeneration()
            server = nil
            workspaces = []
        }
        await purgeInstallationData(installationId, knownWorkspaceIds: knownWorkspaceIds)
        updateIntentCatalog(for: installationId)
        guard installationStore.activeInstallation != nil else {
            askForPairing()
            return .needsPairing
        }
        // The next machine may have been connected all along. Its connect only
        // checks it again then, as it does for a machine picked by hand.
        selectedConnection?.apply(selectionMoved ? .arrivedAfterRemoval : .connectFollows)
        return .connectNext
    }

    /// For a caller that isn't inside the revoked machine's attempt, like
    /// selecting a machine revoked in the background: it waits for the next
    /// machine's connect.
    private func revokeSelectedConnectionAndConnectNext(_ connection: AidenHostConnection) async {
        let message = Self.revocationMessage
        switch await revokeSelectedConnection(connection) {
        case .notSelected:
            return
        case .needsPairing:
            presentedError = message
        case .connectNext:
            await connectActiveInstallation()
            presentedError = message
        }
    }

    /// Nothing here reaches the person: not the error, not the pairing screen.
    /// With nothing on screen the purge runs now, as it does for the selected
    /// machine, because the credential is dead and no view needs the data.
    func hostConnectionWasRevokedInBackground(_ connection: AidenHostConnection) async {
        guard !connection.isRevoked else { return }
        connection.markRevokedWithPurgePending()
        cancelWorkspaceSaves(instanceId: connection.instanceId)
        guard onScreenViews[connection.instanceId] == nil else { return }
        await completeRevokedPurge(instanceId: connection.instanceId)?.value
    }

    /// Pairing shows only when no machine remains to fall back on.
    func hostConnectionNeedsPairing(_ connection: AidenHostConnection) {
        guard hostConnectionIsSelected(connection),
              let next = machine(after: connection),
              (try? installationStore.setActive(next.instanceId)) != nil else { return }
        syncSelectedConnection()
        advanceActivationGeneration()
        settleArrivingMachine()
        updateIntentCatalog(for: nil)
        Task { await connectActiveInstallation() }
    }

    /// The next machine in pairing order that could still connect.
    private func machine(after connection: AidenHostConnection) -> AidenHostConnection? {
        let ordered = hosts.ordered
        let position = ordered.firstIndex { $0 === connection } ?? 0
        return (ordered[position...].dropFirst() + ordered[..<position]).first {
            !$0.isRevoked && $0.connectionState != .needsPairing
        }
    }
}

extension AidenRemoteMutationOutcome: Sendable where Value: Sendable {}

/// Where the removal of one save lane's workspace stands. A lane has one
/// removal at a time, so its events need no token.
struct AidenWorkspaceRemovalMachine: Equatable, Sendable {
    enum State: Equatable, Sendable {
        case open
        /// Queued or on its way. A save made now waits behind it, and is sent
        /// if the machine refuses it.
        case removing
        /// The machine removed the workspace, so a later save has nothing to
        /// change. `settling` until the removal has read the list back.
        case removed(settling: Bool)
        /// The pairing changed or ended and the lane was dropped. What is shown
        /// belongs to the new pairing.
        case cancelled
    }

    enum Event: Equatable, Sendable {
        case remove
        case machineRemovedIt
        /// Whatever came of it.
        case ended
        case pairingEnded
    }

    enum Effect: Equatable, Sendable {
        case queueRemoval
        case joinRemoval
        case showWorkspace
        case forgetLane
    }

    private(set) var state: State = .open

    var acceptsSaves: Bool {
        switch state {
        case .open, .removing: true
        case .removed, .cancelled: false
        }
    }

    var isRunning: Bool {
        switch state {
        case .removing, .removed(settling: true): true
        case .open, .removed(settling: false), .cancelled: false
        }
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (state, event) {
        case (.open, .remove):
            state = .removing
            return [.queueRemoval]
        case (.removing, .remove), (.removed(settling: true), .remove):
            return [.joinRemoval]
        case (.removing, .machineRemovedIt):
            state = .removed(settling: true)
            return []
        case (.removing, .ended):
            state = .open
            return [.showWorkspace]
        case (.removed(settling: true), .ended):
            state = .removed(settling: false)
            return [.showWorkspace, .forgetLane]
        case (.open, .pairingEnded), (.removing, .pairingEnded), (.removed, .pairingEnded):
            state = .cancelled
            return []
        case (.open, .machineRemovedIt), (.open, .ended),
             (.removed(settling: false), .remove), (.removed(settling: false), .ended),
             (.removed, .machineRemovedIt),
             (.cancelled, .remove), (.cancelled, .machineRemovedIt), (.cancelled, .ended), (.cancelled, .pairingEnded):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []
        }
    }
}

/// One workspace's Workspace Settings saves from this phone, sent one at a
/// time in the order they were made. It lasts as long as the pairing, so the
/// revisions its saves earned stay known.
@MainActor
private final class AidenWorkspaceSaveLane {
    let workspaceId: String
    init(workspaceId: String) { self.workspaceId = workspaceId }
    /// The save nobody has sent yet, which takes newer edits.
    var waiting: AidenQueuedWorkspaceSave?
    /// The last save or removal queued; the next one waits for it, so a
    /// save and a removal of the workspace never reach the machine at once.
    var tail: Task<Void, Never>?
    /// Every save still queued or on its way.
    var tasks: [Task<AidenRemoteMutationOutcome<AidenWorkspace>, Never>] = []
    var removalStage = AidenWorkspaceRemovalMachine()
    /// The removal queued or on its way, which a second Remove joins.
    var removal: Task<AidenRemoteMutationOutcome<Void>, Never>?
    /// The revisions the machine gave this phone's saves, so a later save
    /// chains on them rather than on the copy it was drafted from.
    var ownRevisions: [String] = []

    /// Nothing is queued or on its way.
    var isIdle: Bool { tasks.isEmpty && !removalStage.isRunning }
}

/// A queued save: the fields it changes, the revision it was drafted on, and
/// the shown edits it settles.
@MainActor
private final class AidenQueuedWorkspaceSave {
    let context: AidenRemoteRequestContext
    let workspaceId: String
    let baseRevision: String
    var name: String?
    var permission: AidenWorkspacePermission?
    var memoryEnabled: Bool?
    var versions: Set<Int>
    var task: Task<AidenRemoteMutationOutcome<AidenWorkspace>, Never>?

    init(
        context: AidenRemoteRequestContext,
        workspaceId: String,
        baseRevision: String,
        name: String?,
        permission: AidenWorkspacePermission?,
        memoryEnabled: Bool?,
        versions: Set<Int>
    ) {
        self.context = context
        self.workspaceId = workspaceId
        self.baseRevision = baseRevision
        self.name = name
        self.permission = permission
        self.memoryEnabled = memoryEnabled
        self.versions = versions
    }
}

/// Asks iOS for time to finish a change the person has already left behind,
/// so leaving the app doesn't strand it on its way to the machine.
@MainActor
private final class AidenBackgroundTime {
    private var identifier = UIBackgroundTaskIdentifier.invalid

    init(named name: String) {
        identifier = UIApplication.shared.beginBackgroundTask(withName: name) { [weak self] in
            self?.end()
        }
    }

    func end() {
        guard identifier != .invalid else { return }
        UIApplication.shared.endBackgroundTask(identifier)
        identifier = .invalid
    }
}
