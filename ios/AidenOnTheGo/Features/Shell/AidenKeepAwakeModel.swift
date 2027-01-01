import Foundation
import Observation

/// A computer's keep-awake route (contract revision 71).
protocol AidenKeepAwakeTransport: Sendable {
    func keepAwake() async throws -> AidenKeepAwakeStatus
    func updateKeepAwake(revision: String, enabled: Bool) async throws -> AidenKeepAwakeStatus
}

extension AidenRemoteClient: AidenKeepAwakeTransport {}

/// The Computer page's keep-awake switch (concept 22). It belongs to one
/// computer at a time: another computer starts from the loading switch. A
/// flip shows at once and is saved on a task the page doesn't own, so going
/// Back never cancels it; only the computer's refusal puts the switch back.
///
/// The switch shows only where the computer can keep itself awake. A host
/// older than revision 71 has no route, and `aiden serve` answers 404, so
/// both leave the row out instead of offering a switch that can't work.
@MainActor
@Observable
final class AidenKeepAwakeModel {
    private(set) var status: AidenKeepAwakeStatus?
    /// The value being saved, shown in place of `status` until the computer answers.
    private(set) var pendingEnabled: Bool?
    private(set) var errorMessage: String?
    /// A read is running and nothing is known yet.
    private(set) var isLoading = false
    /// The computer has no keep-awake route, or can't keep itself awake.
    private(set) var isUnavailable = false

    @ObservationIgnored private var computerId: String?
    @ObservationIgnored private var deviceId: String?
    @ObservationIgnored private let snapshotCache: AidenReadSnapshotCache?
    @ObservationIgnored private var hasComputer = false
    /// Bumped when the computer changes: an answer for the old one is dropped.
    @ObservationIgnored private var computerGeneration = 0
    /// Bumped by each write: a read that started before it is older than the write.
    @ObservationIgnored private var writeGeneration = 0
    /// Bumped by each read, so only the newest read settles `isLoading`.
    @ObservationIgnored private var readGeneration = 0
    @ObservationIgnored private(set) var saveTask: Task<Void, Never>?

    init(snapshotCache: AidenReadSnapshotCache? = nil) {
        self.snapshotCache = snapshotCache
    }

    static let couldNotSave = String(localized: "Couldn't change keep-awake. Try again.")
    static let changedElsewhere = String(localized: "Keep-awake changed on the computer. It shows the computer's setting now.")
    /// A conflict whose follow-up read failed: the switch may not match the computer.
    static let changedElsewhereUnread = String(localized: "Keep-awake changed on the computer. Open this page again to see it.")
    static let notConnected = String(localized: "Connect to this computer to change keep-awake.")

    /// What the switch shows: the value being saved, else the computer's, else nil while loading.
    var isOn: Bool? { pendingEnabled ?? status?.enabled }

    /// The row is shown while the first read runs (as a loading switch) and
    /// once the computer says it can keep itself awake.
    var showsRow: Bool {
        if isUnavailable { return false }
        if let status { return status.supported }
        return isLoading
    }

    /// The computer is holding itself awake right now, when it can tell.
    var isHoldingAwake: Bool { status?.supported == true && status?.active == true }

    var isSaving: Bool { pendingEnabled != nil }

    /// Reads `computerId`'s setting. Nil transport means the computer can't be
    /// asked (offline, or a host that has no route): the row is left out unless
    /// a saved setting from an earlier read is already available.
    func load(
        computerId: String?,
        deviceId: String? = nil,
        transport: (any AidenKeepAwakeTransport)?
    ) async {
        adopt(computerId, deviceId: deviceId)
        let computer = computerGeneration
        let writes = writeGeneration
        if status == nil, let snapshotCache, let computerId, let deviceId,
           let cached = await snapshotCache.load(
               AidenKeepAwakeStatus.self,
               key: AidenReadSnapshotKey.keepAwake,
               instanceId: computerId,
               deviceId: deviceId
           ),
           computer == computerGeneration, writes == writeGeneration, pendingEnabled == nil {
            status = cached.payload
            isUnavailable = !cached.payload.supported
        }
        guard let transport else {
            if status == nil { isUnavailable = true }
            isLoading = false
            return
        }
        readGeneration += 1
        let read = readGeneration
        let requestFence = computerId.flatMap { snapshotCache?.currentFence(for: $0) }
        if status == nil { isLoading = true }
        defer { if computer == computerGeneration, read == readGeneration { isLoading = false } }
        do {
            let loaded = try await transport.keepAwake()
            guard computer == computerGeneration, writes == writeGeneration, pendingEnabled == nil else { return }
            status = loaded
            isUnavailable = !loaded.supported
            // The switch matches the computer now, so nothing is left to say.
            errorMessage = nil
            persistSnapshot(loaded, computerId: computerId, deviceId: deviceId, expectedFence: requestFence)
        } catch {
            guard computer == computerGeneration, !(error is CancellationError), !Task.isCancelled else { return }
            // No route here (an older host or `aiden serve`): leave the row out.
            if Self.isMissingRoute(error) {
                // A save since then knows better than a read from before it.
                guard writes == writeGeneration, pendingEnabled == nil else { return }
                status = nil
                isUnavailable = true
                removeSnapshot(computerId: computerId, deviceId: deviceId)
                return
            }
            // A failed re-read keeps the value already on screen; a first
            // read that fails leaves the row out rather than offer a switch
            // with no value.
            if status == nil { isUnavailable = true }
        }
    }

    /// Flips the switch at once and saves it. Returns the save, or nil when
    /// nothing was sent (no value yet, a save already running, no change).
    @discardableResult
    func setEnabled(_ enabled: Bool, transport: (any AidenKeepAwakeTransport)?) -> Task<Void, Never>? {
        guard let current = status, current.supported, pendingEnabled == nil, current.enabled != enabled else { return nil }
        guard let transport else {
            errorMessage = Self.notConnected
            return nil
        }
        pendingEnabled = enabled
        errorMessage = nil
        writeGeneration += 1
        let computer = computerGeneration
        // Not tied to the page: going Back must not cancel a change the
        // switch already shows.
        let task = Task { @MainActor in
            await self.save(enabled, over: current, computer: computer, transport: transport)
        }
        saveTask = task
        return task
    }

    private func save(
        _ enabled: Bool,
        over current: AidenKeepAwakeStatus,
        computer: Int,
        transport: any AidenKeepAwakeTransport
    ) async {
        defer { if computer == computerGeneration { saveTask = nil } }
        let requestFence = computerId.flatMap { snapshotCache?.currentFence(for: $0) }
        do {
            let saved = try await transport.updateKeepAwake(revision: current.revision, enabled: enabled)
            guard computer == computerGeneration else { return }
            status = saved
            pendingEnabled = nil
            persistSnapshot(saved, computerId: computerId, deviceId: deviceId, expectedFence: requestFence)
        } catch let error as AidenRemoteClientError where error.isRevisionConflict {
            // Changed on the computer since this page read it: show what the
            // computer holds now and say so, rather than overwrite it.
            let fresh = await reread(computer: computer, transport: transport)
            guard computer == computerGeneration else { return }
            settle(fresh: fresh, over: current, message: fresh == nil ? Self.changedElsewhereUnread : Self.changedElsewhere)
            if let fresh { persistSnapshot(fresh, computerId: computerId, deviceId: deviceId, expectedFence: requestFence) }
        } catch where Self.isMissingRoute(error) {
            guard computer == computerGeneration else { return }
            pendingEnabled = nil
            status = nil
            isUnavailable = true
            removeSnapshot(computerId: computerId, deviceId: deviceId)
        } catch where Self.isRefusal(error) {
            // The computer answered no: it kept what it had.
            guard computer == computerGeneration else { return }
            pendingEnabled = nil
            status = current
            errorMessage = Self.couldNotSave
        } catch {
            // No answer (a timeout, a dropped connection, a stop): the write
            // may have landed. Ask the computer rather than guess, and say it
            // failed only when the computer doesn't hold the new value.
            let fresh = await reread(computer: computer, transport: transport)
            guard computer == computerGeneration else { return }
            settle(fresh: fresh, over: current, message: fresh?.enabled == enabled ? nil : Self.couldNotSave)
            if let fresh { persistSnapshot(fresh, computerId: computerId, deviceId: deviceId, expectedFence: requestFence) }
        }
    }

    private func reread(computer: Int, transport: any AidenKeepAwakeTransport) async -> AidenKeepAwakeStatus? {
        guard computer == computerGeneration else { return nil }
        return try? await transport.keepAwake()
    }

    /// Shows what the computer holds, or the value from before the flip when
    /// it couldn't be read.
    private func settle(fresh: AidenKeepAwakeStatus?, over current: AidenKeepAwakeStatus, message: String?) {
        status = fresh ?? current
        isUnavailable = fresh.map { !$0.supported } ?? false
        pendingEnabled = nil
        errorMessage = message
    }

    /// The computer answered with a status: it read the write and refused it.
    static func isRefusal(_ error: Error) -> Bool {
        switch error as? AidenRemoteClientError {
        case .server?, .unexpectedStatus?: true
        default: false
        }
    }

    /// A 404: the computer has no keep-awake route.
    static func isMissingRoute(_ error: Error) -> Bool {
        switch error as? AidenRemoteClientError {
        case .server(404, _)?, .unexpectedStatus(404)?: true
        default: false
        }
    }

    private func adopt(_ id: String?, deviceId: String?) {
        guard !hasComputer || id != computerId || deviceId != self.deviceId else { return }
        hasComputer = true
        computerId = id
        self.deviceId = deviceId
        computerGeneration += 1
        status = nil
        pendingEnabled = nil
        errorMessage = nil
        isLoading = false
        isUnavailable = false
        saveTask = nil
    }

    private func persistSnapshot(
        _ status: AidenKeepAwakeStatus,
        computerId: String?,
        deviceId: String?,
        expectedFence: UInt64?
    ) {
        guard let snapshotCache, let computerId, let deviceId else { return }
        snapshotCache.enqueueSave(
            status,
            key: AidenReadSnapshotKey.keepAwake,
            instanceId: computerId,
            deviceId: deviceId,
            serverRevision: status.revision,
            expectedFence: expectedFence
        )
    }

    private func removeSnapshot(computerId: String?, deviceId: String?) {
        guard let snapshotCache, let computerId, let deviceId else { return }
        Task {
            await snapshotCache.remove(
                key: AidenReadSnapshotKey.keepAwake,
                instanceId: computerId,
                deviceId: deviceId
            )
        }
    }
}
