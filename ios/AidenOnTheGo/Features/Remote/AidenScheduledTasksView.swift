import Foundation
import Observation
import SwiftUI

struct AidenScheduledTaskAccess: Equatable, Sendable {
    let canRead: Bool
    let canWrite: Bool

    static let unavailable = Self(canRead: false, canWrite: false)

    static func resolve(
        installation: AidenInstallation?,
        instanceId: String,
        deviceId: String,
        isCurrent: Bool
    ) -> Self {
        guard isCurrent,
              let installation,
              installation.instanceId == instanceId,
              installation.deviceId == deviceId else { return .unavailable }
        return Self(
            canRead: installation.hasNegotiatedAccess(to: .scheduleRead),
            canWrite: installation.hasNegotiatedAccess(to: .scheduleWrite)
        )
    }
}

actor AidenScheduledTaskCache {
    static let shared = AidenScheduledTaskCache()

    struct Snapshot: Codable, Sendable {
        let instanceId: String
        var tasks: [AidenScheduledTask]
        var settings: AidenScheduledSettings?
        var runs: [String: [AidenScheduledRun]]
    }

    private let root: URL
    private let fileManager: FileManager
    private let maximumBytes = 10 * 1_024 * 1_024

    init(root: URL? = nil, fileManager: FileManager = .default) {
        self.fileManager = fileManager
        if let root {
            self.root = root
        } else {
            let support = fileManager.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
                ?? fileManager.temporaryDirectory
            self.root = support
                .appending(path: "AidenOnTheGo", directoryHint: .isDirectory)
                .appending(path: "RemoteScheduledTaskCache-v1", directoryHint: .isDirectory)
        }
    }

    func load(instanceId: String) -> Snapshot? {
        let url = file(instanceId: instanceId)
        guard let data = try? Data(contentsOf: url), data.count <= maximumBytes,
              let value = try? JSONDecoder().decode(Snapshot.self, from: data),
              value.instanceId == instanceId else { return nil }
        return value
    }

    func store(
        instanceId: String,
        tasks: [AidenScheduledTask],
        settings: AidenScheduledSettings?
    ) throws {
        let retainedTaskIDs = Set(tasks.map(\.id))
        let retainedRuns = (load(instanceId: instanceId)?.runs ?? [:]).filter {
            retainedTaskIDs.contains($0.key)
        }
        try persist(Snapshot(instanceId: instanceId, tasks: tasks, settings: settings, runs: retainedRuns))
    }

    func store(runs: [AidenScheduledRun], taskId: String, instanceId: String) throws {
        guard var snapshot = load(instanceId: instanceId),
              snapshot.tasks.contains(where: { $0.id == taskId }) else { return }
        snapshot.runs[taskId] = Array(runs.prefix(50))
        try persist(snapshot)
    }

    func purge(instanceId: String) {
        try? fileManager.removeItem(at: file(instanceId: instanceId))
    }

    private func persist(_ snapshot: Snapshot) throws {
        let data = try JSONEncoder().encode(snapshot)
        guard data.count <= maximumBytes else { throw CocoaError(.fileWriteOutOfSpace) }
        let url = file(instanceId: snapshot.instanceId)
        try fileManager.createDirectory(
            at: url.deletingLastPathComponent(),
            withIntermediateDirectories: true,
            attributes: [.protectionKey: FileProtectionType.completeUntilFirstUserAuthentication]
        )
        try data.write(to: url, options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
    }

    private func file(instanceId: String) -> URL {
        root.appending(path: "\(aidenSHA256Hex(instanceId)).json")
    }
}

@MainActor
@Observable
final class AidenScheduledTasksModel {
    private let coordinator: AidenRemoteCoordinator
    private let cache: AidenScheduledTaskCache
    /// Posts finished runs that asked to notify; tests pass one whose
    /// center never raises the system permission prompt.
    private let notifier: AidenScheduledRunNotifier
    private let activationContext: AidenRemoteRequestContext?
    /// The machine this page was opened on. Nil keeps it on the selected machine,
    /// ending when the selection moves.
    let machine: AidenNewWorkTarget?
    private var pendingRunKeys: [String: UUID] = [:]
    private let hapticScope = UUID()
    private var taskStorage: [AidenScheduledTask] = []
    private var settingsStorage: AidenScheduledSettings?
    /// What the editor offers, from `inventory`.
    private(set) var catalog: AidenModelCatalog?
    private(set) var scripts: [AidenScheduledScript] = []
    private(set) var mcpServers: [AidenScheduledMcpServer] = []
    private(set) var hasCurrentMcpInventory = false
    private(set) var isLoading = false
    private(set) var isMutating = false
    /// The value each task's switch was last flipped to, while the Mac hasn't
    /// caught up. Rows read `isEnabled(_:)`; the entry is dropped once the Mac
    /// has the last value chosen, or a save fails.
    private(set) var pendingEnabled: [String: Bool] = [:]
    @ObservationIgnored private var list = AidenScheduledListMachine()
    @ObservationIgnored private var listTask: Task<Void, Never>?
    @ObservationIgnored private var inventory = AidenScheduledInventoryMachine()
    /// Each task with a Pause or Resume out to the Mac now.
    @ObservationIgnored private var switches: [String: AidenScheduledSwitchMachine] = [:]
    /// Run, Delete and Edit waiting on a task's Pause or Resume to land, told
    /// whether it did.
    @ObservationIgnored private var enabledSaveWaiters: [String: [CheckedContinuation<Bool, Never>]] = [:]
    var presentedError: String?
    var outcomeMessage: String?

    init(
        coordinator: AidenRemoteCoordinator,
        cache: AidenScheduledTaskCache = .shared,
        machine: AidenNewWorkTarget? = nil,
        notifier: AidenScheduledRunNotifier = .shared
    ) {
        self.coordinator = coordinator
        self.cache = cache
        self.notifier = notifier
        self.machine = machine
        activationContext = machine.map { try? coordinator.ownerContext(for: $0.instanceId) }
            ?? (try? coordinator.requestContext())
    }

    private var pickedConnection: AidenHostConnection? {
        machine.flatMap { coordinator.hosts.connection(for: $0.instanceId) }
    }

    var isConnected: Bool {
        (machine == nil ? coordinator.connectionState : pickedConnection?.connectionState) == .connected
            && activationContext.map(coordinator.holds) == true
    }
    var canReadSchedules: Bool { currentAccess.canRead }
    var canWriteSchedules: Bool { currentAccess.canWrite }
    var canManageSchedules: Bool { canReadSchedules && canWriteSchedules }
    var tasks: [AidenScheduledTask] { canReadSchedules ? taskStorage : [] }
    var settings: AidenScheduledSettings? { canReadSchedules ? settingsStorage : nil }
    /// Workspaces a task can run in. Hidden No workspace records are left out, except the one a
    /// task already uses, so editing it still shows (and keeps) where it runs, as on the desktop.
    func workspaceChoices(keeping workspaceID: String?) -> [AidenWorkspace] {
        guard canManageSchedules else { return [] }
        return AidenNoWorkspace.choices(machine == nil ? coordinator.workspaces : pickedConnection?.workspaces ?? [], keeping: workspaceID)
            .filter { $0.permission != .none }
    }

    private var currentAccess: AidenScheduledTaskAccess {
        guard let activationContext else { return .unavailable }
        return access(for: activationContext)
    }

    private func access(for context: AidenRemoteRequestContext) -> AidenScheduledTaskAccess {
        AidenScheduledTaskAccess.resolve(
            installation: machine == nil ? coordinator.installationStore.activeInstallation : pickedConnection?.installation,
            instanceId: context.instanceId,
            deviceId: context.deviceId,
            isCurrent: coordinator.holds(context)
        )
    }

    func setHapticsActive(_ active: Bool) {
        if active {
            coordinator.haptics.activate(scope: hapticScope)
        } else {
            coordinator.haptics.deactivate(scope: hapticScope)
        }
    }

    func reconcileAccess() async {
        guard let context = try? requestContext() else {
            clearReadProtectedState()
            return
        }
        let current = access(for: context)
        guard current.canRead else {
            clearReadProtectedState()
            await cache.purge(instanceId: context.instanceId)
            return
        }
        if !current.canWrite {
            scripts = []
            update(inventory: .lostAccess)
        }
    }

    private func requestContext() throws -> AidenRemoteRequestContext {
        guard let activationContext, coordinator.holds(activationContext) else {
            throw AidenRemoteClientError.installationChanged
        }
        return activationContext
    }

    private func update(inventory event: AidenScheduledInventoryMachine.Event) {
        inventory.handle(event)
        if catalog != inventory.catalog { catalog = inventory.catalog }
        if mcpServers != inventory.servers { mcpServers = inventory.servers }
        if hasCurrentMcpInventory != inventory.isCurrent { hasCurrentMcpInventory = inventory.isCurrent }
    }

    /// Reads the list, or waits for the read that is already out. It isn't
    /// the caller's to cancel, since others may be waiting on it too.
    func load() async {
        for effect in list.handle(.load) {
            if case .read(let token) = effect {
                isLoading = true
                listTask = Task {
                    await readList(token)
                    isLoading = false
                }
            }
            await listTask?.value
        }
    }

    /// Reads the list again after a change, even when a read is out: that one
    /// may have left before the change did.
    private func reload() async {
        _ = list.handle(.changed)
        await load()
    }

    private func readList(_ first: AidenScheduledListMachine.Token) async {
        var token = first
        defer { _ = list.handle(.ended(token)) }
        guard let context = try? requestContext() else { return }
        let instanceId = context.instanceId
        guard access(for: context).canRead else { return await hideEverything(of: instanceId) }
        if tasks.isEmpty, let cached = await cache.load(instanceId: instanceId) {
            guard access(for: context).canRead else { return await hideEverything(of: instanceId) }
            taskStorage = cached.tasks.sorted(by: Self.sort)
            settingsStorage = cached.settings
        }
        guard isConnected else { return }
        do {
            let client = try coordinator.remoteClient(for: context)
            var readsInventory = true
            while true {
                async let loadedTasks = client.scheduledTasks()
                async let loadedSettings = client.scheduledSettings()
                let values = try await (loadedTasks, loadedSettings)
                guard access(for: context).canRead else { return await hideEverything(of: instanceId) }
                if case .read(let next) = list.handle(.answered(token)).first {
                    token = next
                    continue
                }
                taskStorage = values.0.sorted(by: Self.sort)
                settingsStorage = values.1
                if readsInventory {
                    readsInventory = false
                    try await readInventory(client, context: context)
                }
                guard case .reading(_, isStale: true) = list.state,
                      case .read(let next) = list.handle(.answered(token)).first else { break }
                token = next
            }
            try? await cache.store(instanceId: instanceId, tasks: taskStorage, settings: settingsStorage)
            await notifier.deliver(instanceId: instanceId, client: client)
            presentedError = nil
        } catch {
            guard access(for: context).canRead else { return await hideEverything(of: instanceId) }
            update(inventory: .failed)
            if !aidenIsCancellation(error) { presentedError = error.localizedDescription }
        }
    }

    private func readInventory(_ client: AidenRemoteClient, context: AidenRemoteRequestContext) async throws {
        guard access(for: context).canWrite else {
            scripts = []
            return update(inventory: .lostAccess)
        }
        update(inventory: .load)
        async let loadedCatalog = client.modelCatalog()
        async let loadedServers = client.scheduledMcpServers()
        let values = try await (loadedCatalog, loadedServers)
        guard access(for: context).canRead, access(for: context).canWrite else {
            return update(inventory: .lostAccess)
        }
        update(inventory: .loaded(values.0, values.1))
    }

    private func hideEverything(of instanceId: String) async {
        clearReadProtectedState()
        await cache.purge(instanceId: instanceId)
    }

    func loadScripts(workspaceId: String?) async {
        guard let context = try? requestContext() else { return }
        guard access(for: context).canRead, access(for: context).canWrite else {
            scripts = []
            presentedError = String(localized: "Schedule write access is required to load task scripts.")
            return
        }
        do {
            let loaded = try await coordinator.remoteClient(for: context).scheduledScripts(workspaceId: workspaceId)
            guard access(for: context).canRead, access(for: context).canWrite else {
                scripts = []
                return
            }
            scripts = loaded
        } catch {
            guard coordinator.holds(context) else { return }
            scripts = []
            presentedError = error.localizedDescription
        }
    }

    func preview(_ draft: AidenScheduledTaskDraft) async throws -> [Date] {
        let context = try requestContext()
        guard access(for: context).canRead, access(for: context).canWrite else {
            throw AidenScheduledTaskAccessError.writeRequired
        }
        let result = try await coordinator.remoteClient(for: context).previewSchedule(
            cron: draft.schedule.trimmingCharacters(in: .whitespacesAndNewlines),
            timezone: draft.timezone.trimmingCharacters(in: .whitespacesAndNewlines)
        )
        guard access(for: context).canRead, access(for: context).canWrite else {
            throw AidenRemoteClientError.installationChanged
        }
        return result
    }

    func save(_ draft: AidenScheduledTaskDraft, replacing task: AidenScheduledTask?) async -> Bool {
        guard draft.reviewValidationMessage(
            replacing: task,
            currentMcpServers: hasCurrentMcpInventory ? mcpServers : nil
        ) == nil, !isMutating, isConnected else {
            if task?.usesLegacyInheritedMcpAccess == true, !hasCurrentMcpInventory {
                presentedError = String(localized: "Refresh the enabled connectors before editing this legacy task.")
            }
            return false
        }
        guard canManageSchedules else {
            presentedError = AidenScheduledTaskAccessError.writeRequired.localizedDescription
            return false
        }
        isMutating = true
        defer { isMutating = false }
        var task = task
        if let edited = task {
            guard let settled = await settled(edited) else { return false }
            task = settled
        }
        guard let context = try? requestContext() else { return false }
        guard access(for: context).canRead, access(for: context).canWrite else {
            presentedError = AidenScheduledTaskAccessError.writeRequired.localizedDescription
            return false
        }
        do {
            let client = try coordinator.remoteClient(for: context)
            let saved = if let task {
                try await client.updateScheduledTask(id: task.id, revision: task.revision, mutation: draft.mutation)
            } else {
                try await client.createScheduledTask(draft.mutation)
            }
            guard access(for: context).canRead, access(for: context).canWrite else {
                presentedError = AidenScheduledTaskAccessError.writeRequired.localizedDescription
                await reload()
                return false
            }
            upsert(saved)
            outcomeMessage = task == nil ? String(localized: "Scheduled task created.") : String(localized: "Scheduled task updated.")
            coordinator.haptics.play(
                .success,
                scope: hapticScope,
                dedupeKey: "scheduled-save:\(saved.id):\(saved.revision)"
            )
            return true
        } catch let error where aidenIsCancellation(error) {
            return false
        } catch {
            guard coordinator.holds(context) else { return false }
            let reason = error.localizedDescription
            coordinator.haptics.play(.error, scope: hapticScope)
            // Reload first: a load that succeeds clears the page's error.
            await reload()
            presentedError = reason
            return false
        }
    }

    /// Whether a task shows as Active: the flip the person just made, until the Mac answers, else the stored value.
    func isEnabled(_ task: AidenScheduledTask) -> Bool {
        pendingEnabled[task.id] ?? task.enabled
    }

    /// The tasks by name, so a row stays put while its switch is flipped.
    var tasksByName: [AidenScheduledTask] {
        tasks.sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
    }

    /// Flips Pause and Resume from the row or the task page.
    func pauseOrResume(_ task: AidenScheduledTask) async {
        await setEnabled(task, !isEnabled(task))
    }

    /// The switch moves at once, with its tick, and the Mac catches up in the
    /// background. Flips made while a save is out are folded in: when it
    /// lands, one more save goes out only if the last value chosen differs
    /// from what the Mac now has. If the Mac answers with a value other than
    /// the one sent, the phone stops asking and reloads rather than sending
    /// again. A failure puts the switch back and reloads. A flip waits for
    /// none of the page's other changes but is not taken while one of them
    /// (an edit, a delete, a run) is out, since both would use the same
    /// revision. Those changes made while a flip is out wait for it to land
    /// and go out against the revision it brought back.
    func setEnabled(_ task: AidenScheduledTask, _ enabled: Bool) async {
        guard isConnected, !isMutating, let context = try? requestContext() else { return }
        guard access(for: context).canRead, access(for: context).canWrite else {
            presentedError = AidenScheduledTaskAccessError.writeRequired.localizedDescription
            return
        }
        if isEnabled(task) != enabled {
            coordinator.haptics.play(.selection, scope: hapticScope)
        }
        guard let stored = taskStorage.first(where: { $0.id == task.id }) else { return }
        var effects = update(task.id, .flip(enabled, stored: stored.enabled, revision: stored.revision))
        while case .send(let wanted) = effects.first {
            guard let current = taskStorage.first(where: { $0.id == task.id }) else {
                _ = update(task.id, .gone)
                return
            }
            do {
                let client = try coordinator.remoteClient(for: context)
                let updated = wanted
                    ? try await client.resumeScheduledTask(id: current.id, revision: current.revision)
                    : try await client.pauseScheduledTask(id: current.id, revision: current.revision)
                guard access(for: context).canRead, access(for: context).canWrite else {
                    _ = update(task.id, .failed)
                    await reload()
                    return
                }
                upsert(updated)
                effects = update(task.id, .answered(updated.enabled))
            } catch let error where aidenIsCancellation(error) {
                _ = update(task.id, .failed)
                return
            } catch {
                _ = update(task.id, .failed)
                guard coordinator.holds(context) else { return }
                let reason = error.localizedDescription
                coordinator.haptics.play(.error, scope: hapticScope)
                // Reload first: a load that succeeds clears the page's error.
                await reload()
                presentedError = reason
                return
            }
        }
        if effects.contains(.reload) { await reload() }
    }

    /// Moves one task's switch, tells whatever waited on its save, and keeps
    /// `pendingEnabled` to the switches that are still being saved.
    private func update(
        _ id: String,
        _ event: AidenScheduledSwitchMachine.Event
    ) -> [AidenScheduledSwitchMachine.Effect] {
        var machine = switches[id] ?? AidenScheduledSwitchMachine()
        let effects = machine.handle(event)
        switches[id] = machine.save == nil ? nil : machine
        if pendingEnabled[id] != machine.save?.wanted { pendingEnabled[id] = machine.save?.wanted }
        for case .ended(let landed) in effects {
            enabledSaveWaiters.removeValue(forKey: id)?.forEach { $0.resume(returning: landed) }
        }
        return effects
    }

    /// The task to send a Run, Delete or Edit for. With no Pause or Resume
    /// out, that is the task the person saw. With one out, the change waits
    /// for it, since the Mac gives every save a new revision, and then goes
    /// out against the task the Mac answered with, when the flip began from
    /// the task the person saw. Nil when the flip failed (its error is up)
    /// or the task is gone.
    private func settled(_ task: AidenScheduledTask) async -> AidenScheduledTask? {
        guard let base = switches[task.id]?.save?.base else { return task }
        let landed = await withCheckedContinuation { continuation in
            enabledSaveWaiters[task.id, default: []].append(continuation)
        }
        guard landed else { return nil }
        guard base == task.revision else { return task }
        return taskStorage.first { $0.id == task.id }
    }

    func remove(_ task: AidenScheduledTask) async -> Bool {
        guard !isMutating, isConnected else { return false }
        guard canManageSchedules else {
            presentedError = AidenScheduledTaskAccessError.writeRequired.localizedDescription
            return false
        }
        isMutating = true
        defer { isMutating = false }
        guard let task = await settled(task) else { return false }
        guard let context = try? requestContext() else { return false }
        guard access(for: context).canRead, access(for: context).canWrite else {
            presentedError = AidenScheduledTaskAccessError.writeRequired.localizedDescription
            return false
        }
        do {
            try await coordinator.remoteClient(for: context).removeScheduledTask(id: task.id, revision: task.revision)
            guard access(for: context).canRead, access(for: context).canWrite else {
                await reload()
                return false
            }
            taskStorage.removeAll { $0.id == task.id }
            _ = list.handle(.changed)
            try? await cache.store(
                instanceId: context.instanceId,
                tasks: taskStorage,
                settings: settingsStorage
            )
            coordinator.haptics.play(
                .success,
                scope: hapticScope,
                dedupeKey: "scheduled-remove:\(task.id):\(task.revision)"
            )
            return true
        } catch let error where aidenIsCancellation(error) {
            return false
        } catch {
            guard coordinator.holds(context) else { return false }
            let reason = error.localizedDescription
            coordinator.haptics.play(.error, scope: hapticScope)
            // Reload first: a load that succeeds clears the page's error.
            await reload()
            presentedError = reason
            return false
        }
    }

    func run(_ task: AidenScheduledTask) async {
        guard !isMutating, isConnected else { return }
        guard canManageSchedules else {
            presentedError = AidenScheduledTaskAccessError.writeRequired.localizedDescription
            return
        }
        isMutating = true
        defer { isMutating = false }
        guard let task = await settled(task) else { return }
        let key = pendingRunKeys[task.id] ?? UUID()
        pendingRunKeys[task.id] = key
        guard let context = try? requestContext() else { return }
        guard access(for: context).canRead, access(for: context).canWrite else {
            presentedError = AidenScheduledTaskAccessError.writeRequired.localizedDescription
            return
        }
        do {
            let accepted = try await coordinator.remoteClient(for: context).runScheduledTask(
                id: task.id,
                revision: task.revision,
                idempotencyKey: key
            )
            guard access(for: context).canRead, access(for: context).canWrite else {
                await reload()
                return
            }
            pendingRunKeys[task.id] = nil
            outcomeMessage = String(localized: "Run accepted (\(accepted.runId.prefix(12))…). It continues on your paired computer if this phone disconnects.")
            coordinator.haptics.play(
                .actionStarted,
                scope: hapticScope,
                dedupeKey: "scheduled-run:\(task.id):\(key.uuidString)"
            )
            await reload()
        } catch let error where aidenIsCancellation(error) {
            return
        } catch {
            guard coordinator.holds(context) else { return }
            if !Self.isAmbiguous(error) { pendingRunKeys[task.id] = nil }
            presentedError = error.localizedDescription
            coordinator.haptics.play(Self.isAmbiguous(error) ? .warning : .error, scope: hapticScope)
        }
    }

    func runs(_ task: AidenScheduledTask) async throws -> [AidenScheduledRun] {
        let context = try requestContext()
        guard access(for: context).canRead else { throw AidenScheduledTaskAccessError.readRequired }
        let instanceId = context.instanceId
        do {
            let values = try await coordinator.remoteClient(for: context).scheduledRuns(taskId: task.id)
            guard access(for: context).canRead else {
                throw AidenRemoteClientError.installationChanged
            }
            try? await cache.store(runs: values, taskId: task.id, instanceId: instanceId)
            return values
        } catch {
            guard access(for: context).canRead else {
                await cache.purge(instanceId: instanceId)
                throw AidenScheduledTaskAccessError.readRequired
            }
            if let retained = await cache.load(instanceId: instanceId)?.runs[task.id] {
                guard access(for: context).canRead else {
                    throw AidenRemoteClientError.installationChanged
                }
                return retained
            }
            guard coordinator.holds(context) else {
                throw AidenRemoteClientError.installationChanged
            }
            throw error
        }
    }

    func updateSettings(_ mutation: AidenScheduledSettingsMutation) async -> Bool {
        guard let settings, !isMutating, isConnected else { return false }
        guard canManageSchedules else {
            presentedError = AidenScheduledTaskAccessError.writeRequired.localizedDescription
            return false
        }
        isMutating = true
        defer { isMutating = false }
        guard let context = try? requestContext() else { return false }
        guard access(for: context).canRead, access(for: context).canWrite else {
            presentedError = AidenScheduledTaskAccessError.writeRequired.localizedDescription
            return false
        }
        do {
            let updated = try await coordinator.remoteClient(for: context).updateScheduledSettings(
                revision: settings.revision,
                mutation: mutation
            )
            guard access(for: context).canRead, access(for: context).canWrite else {
                await reload()
                return false
            }
            settingsStorage = updated
            _ = list.handle(.changed)
            try? await cache.store(instanceId: context.instanceId, tasks: taskStorage, settings: updated)
            coordinator.haptics.play(
                .success,
                scope: hapticScope,
                dedupeKey: "scheduled-settings:\(updated.revision)"
            )
            return true
        } catch let error where aidenIsCancellation(error) {
            return false
        } catch {
            guard coordinator.holds(context) else { return false }
            let reason = error.localizedDescription
            coordinator.haptics.play(.error, scope: hapticScope)
            // Reload first: a load that succeeds clears the page's error.
            await reload()
            presentedError = reason
            return false
        }
    }

    private func upsert(_ task: AidenScheduledTask) {
        guard canManageSchedules else { return }
        taskStorage.removeAll { $0.id == task.id }
        taskStorage.append(task)
        taskStorage.sort(by: Self.sort)
        _ = list.handle(.changed)
        if let instanceId = activationContext?.instanceId,
           activationContext.map(coordinator.holds) == true {
            let taskSnapshot = taskStorage
            let settingsSnapshot = settingsStorage
            Task {
                try? await cache.store(
                    instanceId: instanceId,
                    tasks: taskSnapshot,
                    settings: settingsSnapshot
                )
            }
        }
    }

    private func clearReadProtectedState() {
        taskStorage = []
        settingsStorage = nil
        scripts = []
        update(inventory: .lostAccess)
        outcomeMessage = nil
    }

    private static func sort(_ left: AidenScheduledTask, _ right: AidenScheduledTask) -> Bool {
        if left.enabled != right.enabled { return left.enabled }
        if left.nextRunAt != right.nextRunAt { return (left.nextRunAt ?? .distantFuture) < (right.nextRunAt ?? .distantFuture) }
        return left.name.localizedCaseInsensitiveCompare(right.name) == .orderedAscending
    }

    static func isAmbiguous(_ error: Error) -> Bool {
        AidenRemoteFailureClassification.isAmbiguous(error, policy: .cachedRejectionLedger)
    }
}

private enum AidenScheduledTaskAccessError: LocalizedError {
    case readRequired
    case writeRequired

    var errorDescription: String? {
        switch self {
        case .readRequired:
            String(localized: "Schedule read access is required to view tasks and run history.")
        case .writeRequired:
            String(localized: "Schedule write access is required to change scheduled tasks.")
        }
    }
}

struct AidenScheduledTaskDetailView: View {
    @Environment(\.aidenPalette) private var palette
    @Bindable var model: AidenScheduledTasksModel
    let taskId: String
    @State private var runs = AidenComputerReadingModel<[AidenScheduledRun]>()
    @State private var isEditing = false
    @State private var isConfirmingDelete = false
    @State private var isConfirmingRun = false
    @Environment(\.dismiss) private var dismiss

    private var task: AidenScheduledTask? {
        guard model.canReadSchedules else { return nil }
        return model.tasks.first { $0.id == taskId }
    }

    var body: some View {
        let cardFill = AidenSettingsTokens.cardFill(palette)
        let pageBackground = AidenSettingsTokens.pageBackground(palette)
        List {
            if !model.canReadSchedules {
                ContentUnavailableView(
                    "Schedule access required",
                    systemImage: "lock.shield",
                    description: Text("Schedule read access was removed. Task details and cached run history are hidden.")
                )
                .listRowBackground(Color.clear)
            } else if let task {
                Section("Task") {
                    LabeledContent("Status", value: task.running ? "Running" : (model.isEnabled(task) ? "Active" : "Paused"))
                    LabeledContent(
                        "Schedule",
                        value: AidenScheduledTaskPresentation.cadence(schedule: task.schedule)
                    )
                    LabeledContent("Timezone", value: task.timezone)
                    LabeledContent("Mode", value: task.mode.title)
                    LabeledContent("Permission", value: task.permission.title)
                    if let mcpAccessSummary = task.mcpAccessSummary {
                        LabeledContent("Connectors", value: mcpAccessSummary)
                    }
                    if let prompt = task.prompt { Text(prompt).textSelection(.enabled) }
                }
                .listRowBackground(cardFill)
                if model.canWriteSchedules {
                    Section("Actions") {
                        Button("Run now", systemImage: "play.fill") { isConfirmingRun = true }
                        Button(model.isEnabled(task) ? "Pause" : "Resume", systemImage: model.isEnabled(task) ? "pause" : "play") {
                            Task { await model.pauseOrResume(task) }
                        }
                        Button("Edit", systemImage: "pencil") { isEditing = true }
                            .disabled(!task.canBeginEdit(hasCurrentMcpInventory: model.hasCurrentMcpInventory))
                        Button("Delete", systemImage: "trash", role: .destructive) { isConfirmingDelete = true }
                        if task.usesLegacyInheritedMcpAccess, !model.hasCurrentMcpInventory {
                            Label(
                                "Editing is unavailable until Aiden refreshes the enabled connectors.",
                                systemImage: "arrow.clockwise"
                            )
                            .font(.footnote)
                            .foregroundStyle(palette.secondary)
                        }
                    }
                    .listRowBackground(cardFill)
                    .disabled(!model.isConnected || model.isMutating)
                } else {
                    Section {
                        Label(
                            "View only — schedule write access is required to run, pause, edit, or delete this task.",
                            systemImage: "eye"
                        )
                        .font(.footnote)
                        .foregroundStyle(palette.secondary)
                    }
                    .listRowBackground(cardFill)
                }
                Section("Run history") {
                    if runs.value?.isEmpty == true {
                        Text("No completed runs yet.").foregroundStyle(palette.secondary)
                    } else if runs.value == nil, runs.isLoading {
                        ProgressView()
                    }
                    if let failure = runs.failure, !runs.isLoading {
                        AidenLoadFailureLine("Couldn't load past runs.", reason: failure) { Task { await loadRuns() } }
                    }
                    ForEach(runs.value ?? []) { run in
                        VStack(alignment: .leading, spacing: AidenSpacing.xs) {
                            HStack { Text(run.status.capitalized).font(.headline); Spacer(); Text(run.startedAt, style: .relative).font(.caption) }
                            if let summary = run.summary { Text(summary).font(.body).textSelection(.enabled) }
                            if let code = run.errorCode { Text(code).font(.caption).foregroundStyle(palette.dangerText) }
                        }
                    }
                }
                .listRowBackground(cardFill)
            } else {
                ContentUnavailableView("Task removed", systemImage: "trash")
                    .listRowBackground(Color.clear)
            }
        }
        .scrollContentBackground(.hidden)
        .background(pageBackground.ignoresSafeArea())
        .navigationTitle(task?.name ?? "Task")
        .sheet(isPresented: $isEditing) {
            if let task, task.canBeginEdit(hasCurrentMcpInventory: model.hasCurrentMcpInventory) {
                AidenScheduledTaskEditor(model: model, task: task) { isEditing = false }
            } else {
                NavigationStack {
                    ContentUnavailableView(
                        "Connector list required",
                        systemImage: "arrow.clockwise",
                        description: Text("Refresh scheduled tasks before editing this legacy task so Aiden can freeze its exact connector access.")
                    )
                    .padding(AidenSpacing.l)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .background(pageBackground.ignoresSafeArea())
                    .navigationTitle("Edit task")
                    .navigationBarTitleDisplayMode(.inline)
                    .toolbar {
                        ToolbarItem(placement: .cancellationAction) { Button("Close") { isEditing = false } }
                    }
                }
            }
        }
        .alert("Scheduled tasks", isPresented: Binding(
            get: { model.presentedError != nil && !isEditing },
            set: { if !$0 { model.presentedError = nil } }
        )) { Button("OK") { model.presentedError = nil } } message: {
            Text(model.presentedError ?? "")
        }
        .confirmationDialog("Run this task now?", isPresented: $isConfirmingRun, titleVisibility: .visible) {
            if model.canManageSchedules, let task {
                Button("Run now") { Task { await model.run(task); await loadRuns() } }
            }
            Button("Cancel", role: .cancel) {}
        } message: { Text("Aiden Agent owns the run. It continues if this phone disconnects.") }
        .confirmationDialog("Delete this scheduled task?", isPresented: $isConfirmingDelete, titleVisibility: .visible) {
            if model.canManageSchedules, let task {
                Button("Delete", role: .destructive) { Task { if await model.remove(task) { dismiss() } } }
            }
            Button("Cancel", role: .cancel) {}
        }
        .task { await loadRuns() }
        .onChange(of: model.canReadSchedules) { _, canRead in
            if !canRead {
                isEditing = false
                isConfirmingDelete = false
                isConfirmingRun = false
            }
        }
        .onChange(of: model.canWriteSchedules) { _, canWrite in
            if !canWrite {
                isEditing = false
                isConfirmingDelete = false
                isConfirmingRun = false
            }
        }
        .onChange(of: model.hasCurrentMcpInventory) { _, hasInventory in
            if !hasInventory, task?.usesLegacyInheritedMcpAccess == true {
                isEditing = false
            }
        }
    }

    private func loadRuns() async {
        guard let task else { return }
        await runs.load(from: task.id) { try await model.runs(task) }
    }
}

struct AidenScheduledTaskEditor: View {
    @Environment(\.aidenPalette) private var palette
    @Bindable var model: AidenScheduledTasksModel
    let task: AidenScheduledTask?
    let onSaved: () -> Void
    @State private var draft: AidenScheduledTaskDraft
    @State private var cadence: AidenScheduledCadence
    @State private var isAdvancedScheduleExpanded: Bool
    @State private var preview = AidenScheduledPreviewModel()
    @State private var isReviewing = false
    @Environment(\.dismiss) private var dismiss

    init(model: AidenScheduledTasksModel, task: AidenScheduledTask?, onSaved: @escaping () -> Void) {
        self.model = model
        self.task = task
        self.onSaved = onSaved
        let configuredTimezone = model.settings?.defaultTimezone
            .trimmingCharacters(in: .whitespacesAndNewlines)
        let defaultTimezone = (configuredTimezone?.isEmpty == false)
            ? configuredTimezone!
            : TimeZone.current.identifier
        let initialDraft: AidenScheduledTaskDraft = task.map {
            AidenScheduledTaskDraft(
                task: $0,
                currentMcpServers: model.hasCurrentMcpInventory ? model.mcpServers : nil
            )
        } ?? AidenScheduledTaskDraft.newManualDefault(timezone: defaultTimezone)
        let parsedCadence = AidenScheduledCadence.parse(cron: initialDraft.schedule)
        _draft = State(initialValue: initialDraft)
        _cadence = State(initialValue: parsedCadence)
        _isAdvancedScheduleExpanded = State(initialValue: parsedCadence.kind == .custom)
    }

    private var reviewValidationMessage: String? {
        draft.reviewValidationMessage(
            replacing: task,
            currentMcpServers: model.hasCurrentMcpInventory ? model.mcpServers : nil
        )
    }

    private var allProviders: [AidenProvider] { model.catalog?.providers ?? [] }
    private var providers: [AidenProvider] { model.catalog?.visibleProviders ?? [] }
    private var selectedProvider: AidenProvider? { allProviders.first { $0.id == draft.providerId } }
    private var models: [AidenModel] { selectedProvider?.visibleModels ?? [] }
    private var currentHiddenModel: AidenModel? {
        selectedProvider?.models.first { $0.id == draft.modelId && $0.isHidden }
    }
    private var currentHiddenProvider: AidenProvider? {
        guard let selectedProvider, selectedProvider.visibleModels.isEmpty else { return nil }
        return selectedProvider
    }
    private var selectedModel: AidenModel? {
        selectedProvider?.models.first { $0.id == draft.modelId }
    }
    private var selectedWorkspaceName: String {
        guard let workspaceId = draft.workspaceId else { return String(localized: "No workspace") }
        return model.workspaceChoices(keeping: workspaceId).first { $0.id == workspaceId }?.name
            ?? String(localized: "Unavailable workspace")
    }
    private var selectedScriptName: String {
        guard let scriptId = draft.scriptId else { return String(localized: "No script") }
        return model.scripts.first { $0.id == scriptId }?.name
            ?? String(localized: "Unavailable script")
    }
    private var unavailableSelectedMcpServerIDs: [String] {
        let availableIDs = Set(model.mcpServers.map(\.id))
        return draft.mcpServerIds.subtracting(availableIDs).sorted()
    }

    private var providerPickerSelection: Binding<String?> {
        Binding(
            get: {
                providers.contains { $0.id == draft.providerId } ? draft.providerId : nil
            },
            set: { draft.providerId = $0 }
        )
    }

    private var modelPickerSelection: Binding<String?> {
        Binding(
            get: {
                models.contains { $0.id == draft.modelId } ? draft.modelId : nil
            },
            set: { draft.modelId = $0 }
        )
    }

    private var scheduleTimeBinding: Binding<Date> {
        Binding(
            get: {
                Calendar.current.date(
                    bySettingHour: cadence.hour,
                    minute: cadence.minute,
                    second: 0,
                    of: Date()
                ) ?? Date()
            },
            set: { date in
                let components = Calendar.current.dateComponents([.hour, .minute], from: date)
                cadence.hour = components.hour ?? 9
                cadence.minute = components.minute ?? 0
                syncScheduleFromCadence()
            }
        )
    }

    private func syncScheduleFromCadence() {
        draft.schedule = cadence.cronExpression
    }

    private func loadPreview() {
        let snapshot = draft
        preview.preview({ try await model.preview(snapshot) }, failed: { model.presentedError = $0 })
    }

    private var canPreviewSchedule: Bool {
        model.isConnected
            && !preview.isLoading
            && !draft.schedule.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            && !draft.timezone.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    var body: some View {
        let cardFill = AidenSettingsTokens.cardFill(palette)
        let pageBackground = AidenSettingsTokens.pageBackground(palette)
        NavigationStack {
            Group {
                if model.canManageSchedules {
                    Form {
                        Section("What should Aiden do?") {
                            TextField("Daily repository brief", text: $draft.name)
                                .accessibilityLabel(Text("Name"))
                            Picker("Mode", selection: $draft.mode) {
                                ForEach(AidenScheduledTaskMode.allCases, id: \.self) { Text($0.title).tag($0) }
                            }
                            if draft.mode == .llm {
                                TextField(
                                    "Summarize unread Git changes and highlight anything risky.",
                                    text: $draft.prompt,
                                    axis: .vertical
                                )
                                .lineLimit(4...10)
                                .accessibilityLabel(Text("Prompt"))
                            } else {
                                Picker("Aiden script", selection: $draft.scriptId) {
                                    Text("Choose a script").tag(String?.none)
                                    ForEach(model.scripts) { Text($0.name).tag(Optional($0.id)) }
                                }
                                Text("Only scripts inventoried by Aiden Agent can be selected. The phone never sends a path.")
                                    .font(.footnote)
                                    .foregroundStyle(palette.secondary)
                            }
                        }
                        .listRowBackground(cardFill)

                        Section {
                            Picker("Repeat", selection: Binding(
                                get: { cadence.kind },
                                set: { kind in
                                    cadence.kind = kind
                                    if kind == .custom {
                                        cadence.customCron = draft.schedule
                                        isAdvancedScheduleExpanded = true
                                    } else {
                                        syncScheduleFromCadence()
                                    }
                                }
                            )) {
                                ForEach(AidenScheduledCadence.Kind.allCases) { kind in
                                    Text(kind.title).tag(kind)
                                }
                            }

                            switch cadence.kind {
                            case .minutes:
                                Stepper(
                                    "Every \(cadence.intervalMinutes) minutes",
                                    value: Binding(
                                        get: { cadence.intervalMinutes },
                                        set: { cadence.intervalMinutes = $0; syncScheduleFromCadence() }
                                    ),
                                    in: 2...59
                                )
                            case .hourly:
                                Picker("Minute", selection: Binding(
                                    get: { cadence.minute },
                                    set: { cadence.minute = $0; syncScheduleFromCadence() }
                                )) {
                                    Text("At the start of the hour").tag(0)
                                    Text("15 minutes past").tag(15)
                                    Text("30 minutes past").tag(30)
                                    Text("45 minutes past").tag(45)
                                    if ![0, 15, 30, 45].contains(cadence.minute) {
                                        Text(
                                            cadence.minute == 1
                                                ? "1 minute past"
                                                : "\(cadence.minute) minutes past"
                                        ).tag(cadence.minute)
                                    }
                                }
                            case .daily, .weekdays:
                                DatePicker("Time", selection: scheduleTimeBinding, displayedComponents: .hourAndMinute)
                            case .weekly:
                                Picker("Day", selection: Binding(
                                    get: { cadence.weekday },
                                    set: { cadence.weekday = $0; syncScheduleFromCadence() }
                                )) {
                                    ForEach(AidenScheduledCadence.weekdayNames, id: \.day) { item in
                                        Text(item.title).tag(item.day)
                                    }
                                }
                                DatePicker("Time", selection: scheduleTimeBinding, displayedComponents: .hourAndMinute)
                            case .monthly:
                                Stepper(
                                    "Day \(cadence.dayOfMonth) of month",
                                    value: Binding(
                                        get: { cadence.dayOfMonth },
                                        set: { cadence.dayOfMonth = $0; syncScheduleFromCadence() }
                                    ),
                                    in: 1...31
                                )
                                DatePicker("Time", selection: scheduleTimeBinding, displayedComponents: .hourAndMinute)
                            case .custom:
                                EmptyView()
                            }

                            LabeledContent("Timezone") {
                                TextField("America/New_York", text: $draft.timezone)
                                    .multilineTextAlignment(.trailing)
                                    .textInputAutocapitalization(.never)
                                    .autocorrectionDisabled()
                            }

                            DisclosureGroup("Advanced schedule", isExpanded: $isAdvancedScheduleExpanded) {
                                TextField("0 9 * * 1-5", text: Binding(
                                    get: { draft.schedule },
                                    set: { newValue in
                                        draft.schedule = newValue
                                        cadence.kind = .custom
                                        cadence.customCron = newValue
                                    }
                                ))
                                .textInputAutocapitalization(.never)
                                .autocorrectionDisabled()
                                .font(.body.monospaced())
                                .accessibilityLabel(Text("Custom cron schedule"))
                            }

                            LabeledContent(
                                "Summary",
                                value: AidenScheduledTaskPresentation.cadence(schedule: draft.schedule)
                            )

                            Button {
                                loadPreview()
                            } label: {
                                HStack {
                                    Text("Preview next runs")
                                    if preview.isLoading {
                                        Spacer()
                                        ProgressView()
                                            .controlSize(.small)
                                    }
                                }
                            }
                            .disabled(!canPreviewSchedule)

                            ForEach(preview.dates, id: \.self) {
                                Text($0.formatted(date: .abbreviated, time: .shortened))
                                    .foregroundStyle(palette.secondary)
                            }
                        } header: {
                            Text("When should it run?")
                        }
                        .listRowBackground(cardFill)

                        if draft.mode == .llm {
                            Section("Run context") {
                                if let currentHiddenProvider {
                                    LabeledContent("Current provider", value: "\(currentHiddenProvider.label) · Hidden")
                                }
                                Picker("Provider", selection: providerPickerSelection) {
                                    Text("App default").tag(String?.none)
                                    ForEach(providers) { provider in
                                        Label {
                                            Text(provider.label)
                                        } icon: {
                                            AidenProviderIcon(
                                                providerID: provider.id,
                                                providerLabel: provider.label,
                                                artwork: provider.artwork,
                                                size: 16
                                            )
                                        }
                                        .tag(Optional(provider.id))
                                    }
                                }
                                if let currentHiddenModel {
                                    LabeledContent("Current model", value: "\(currentHiddenModel.label) · Hidden")
                                }
                                Picker("Model", selection: modelPickerSelection) {
                                    Text("App default").tag(String?.none)
                                    ForEach(models) { candidate in
                                        Text(candidate.label).tag(Optional(candidate.id))
                                    }
                                }
                            }
                            .listRowBackground(cardFill)

                            if !model.mcpServers.isEmpty
                                || !draft.mcpServerIds.isEmpty
                                || task?.usesLegacyInheritedMcpAccess == true {
                                Section("Connectors") {
                                    if task?.usesLegacyInheritedMcpAccess == true {
                                        Text("This legacy task inherits every enabled connector. Saving freezes access to the exact enabled connectors listed here.")
                                            .font(.footnote)
                                            .foregroundStyle(palette.secondary)
                                    }
                                    ForEach(model.mcpServers) { server in
                                        Toggle(server.name, isOn: Binding(
                                            get: { draft.mcpServerIds.contains(server.id) },
                                            set: { selected in
                                                draft.setMcpServer(id: server.id, selected: selected)
                                            }
                                        ))
                                            .aidenSwitchStyle()
                                        .disabled(
                                            !draft.mcpServerIds.contains(server.id)
                                                && draft.mcpServerIds.count >= AidenScheduledTaskDraft.maximumMcpServerCount
                                        )
                                    }
                                    ForEach(unavailableSelectedMcpServerIDs, id: \.self) { serverID in
                                        Toggle(isOn: Binding(
                                            get: { draft.mcpServerIds.contains(serverID) },
                                            set: { selected in
                                                draft.setMcpServer(id: serverID, selected: selected)
                                            }
                                        )) {
                                            VStack(alignment: .leading, spacing: AidenSpacing.xs) {
                                                Text("Unavailable connection")
                                                Text(serverID)
                                                    .font(.caption)
                                                    .foregroundStyle(palette.secondary)
                                            }
                                        }
                                            .aidenSwitchStyle()
                                    }
                                    if model.mcpServers.isEmpty {
                                        Text("No connectors are currently enabled. Saving freezes this task with no connector access.")
                                            .font(.footnote)
                                            .foregroundStyle(palette.secondary)
                                    }
                                    Text("Only enabled server names are shown. Connection details and credentials remain on your computer.")
                                        .font(.footnote)
                                        .foregroundStyle(palette.secondary)
                                }
                                .listRowBackground(cardFill)
                            }
                        }

                        Section("Access and notifications") {
                            Picker("Workspace", selection: $draft.workspaceId) {
                                Text("No workspace").tag(String?.none)
                                ForEach(model.workspaceChoices(keeping: draft.workspaceId)) { Text($0.name).tag(Optional($0.id)) }
                            }
                            Picker("Permission", selection: $draft.permission) {
                                ForEach(AidenScheduledTaskPermission.allCases, id: \.self) { Text($0.title).tag($0) }
                            }
                            .disabled(draft.mode == .script)
                            Toggle("Notify after runs", isOn: $draft.notify)
                                .aidenSwitchStyle()
                            Text("Enabled tasks run on your computer while Aiden is open. Full permission can edit files and run commands without asking.")
                                .font(.footnote)
                                .foregroundStyle(palette.secondary)
                        }
                        .listRowBackground(cardFill)

                        if let validation = reviewValidationMessage {
                            Section {
                                Text(validation).foregroundStyle(palette.dangerText)
                            }
                            .listRowBackground(cardFill)
                        }
                    }
                    .scrollContentBackground(.hidden)
                    .background(pageBackground.ignoresSafeArea())
                } else {
                    ContentUnavailableView(
                        "Schedule write access required",
                        systemImage: "lock.shield",
                        description: Text("Task fields are hidden because this paired device no longer has permission to manage scheduled tasks.")
                    )
                    .padding(AidenSpacing.l)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .background(pageBackground.ignoresSafeArea())
                }
            }
            .navigationTitle(task == nil ? "New task" : "Edit task")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Review") { isReviewing = true }
                        .disabled(!model.canManageSchedules || reviewValidationMessage != nil)
                }
            }
            .alert("Scheduled tasks", isPresented: Binding(
                get: { model.presentedError != nil && !isReviewing },
                set: { if !$0 { model.presentedError = nil } }
            )) { Button("OK") { model.presentedError = nil } } message: {
                Text(model.presentedError ?? "")
            }
            .onChange(of: draft.schedule) { _, _ in
                preview.drop()
            }
            .onChange(of: draft.timezone) { _, _ in
                preview.drop()
            }
            .onChange(of: draft.mode) { _, mode in
                if mode == .script {
                    draft.mcpServerIds.removeAll()
                    draft.permission = .full
                    Task { await model.loadScripts(workspaceId: draft.workspaceId) }
                }
            }
            .onChange(of: draft.providerId) { _, providerId in
                guard let providerId,
                      let provider = providers.first(where: { $0.id == providerId }) else {
                    draft.modelId = nil
                    return
                }
                if !provider.visibleModels.contains(where: { $0.id == draft.modelId }) {
                    draft.modelId = provider.visibleModels.first?.id
                }
            }
            .onChange(of: draft.workspaceId) { _, workspaceId in
                if workspaceId != nil { draft.setWorkspace(workspaceId) }
                if draft.mode == .script { draft.scriptId = nil; Task { await model.loadScripts(workspaceId: workspaceId) } }
            }
            .onChange(of: draft.permission) { _, permission in
                if permission != .full { draft.setPermission(permission) }
            }
            .task {
                guard model.canManageSchedules else { return }
                if draft.providerId == nil { draft.providerId = model.catalog?.defaults["providerId"] }
                if draft.modelId == nil { draft.modelId = model.catalog?.defaults["modelId"] }
                if draft.mode == .script { await model.loadScripts(workspaceId: draft.workspaceId) }
            }
            .onDisappear {
                preview.drop()
            }
            .sheet(isPresented: $isReviewing) {
                NavigationStack {
                    if model.canManageSchedules {
                        Form {
                            Section("Review your task") {
                                LabeledContent("Task", value: draft.name)
                                LabeledContent(
                                    "Schedule",
                                    value: AidenScheduledTaskPresentation.cadence(schedule: draft.schedule)
                                )
                                LabeledContent("Timezone", value: draft.timezone)
                                LabeledContent("Mode", value: draft.mode.title)
                                LabeledContent("Workspace", value: selectedWorkspaceName)
                                LabeledContent("Permission", value: draft.permission.title)
                                if draft.mode == .llm {
                                    LabeledContent("Provider", value: selectedProvider?.label ?? String(localized: "App default"))
                                    LabeledContent("Model", value: selectedModel?.label ?? String(localized: "App default"))
                                    LabeledContent("Connectors") {
                                        Text(draft.mcpAccessReviewSummary(currentMcpServers: model.mcpServers))
                                            .multilineTextAlignment(.trailing)
                                    }
                                } else {
                                    LabeledContent("Script", value: selectedScriptName)
                                }
                                LabeledContent("Notifications", value: draft.notify ? "On" : "Off")
                            }
                            .listRowBackground(cardFill)
                            if draft.mode == .llm, !draft.prompt.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                                Section("What Aiden will do") {
                                    Text(draft.prompt.trimmingCharacters(in: .whitespacesAndNewlines))
                                        .font(.body)
                                }
                                .listRowBackground(cardFill)
                            }
                            Section {
                                Text("Confirm only if this unattended work should run on your computer while the phone is disconnected.")
                            }
                            .listRowBackground(cardFill)
                        }
                        .scrollContentBackground(.hidden)
                        .background(pageBackground.ignoresSafeArea())
                        .navigationTitle("Review task")
                        .navigationBarTitleDisplayMode(.inline)
                        .toolbar {
                            ToolbarItem(placement: .cancellationAction) { Button("Back") { isReviewing = false } }
                            ToolbarItem(placement: .confirmationAction) {
                                Button(task == nil ? "Create" : "Save") {
                                    Task { if await model.save(draft, replacing: task) { isReviewing = false; onSaved(); dismiss() } }
                                }
                                .disabled(
                                    !model.canManageSchedules
                                        || reviewValidationMessage != nil
                                        || model.isMutating
                                )
                            }
                        }
                    } else {
                        ContentUnavailableView(
                            "Schedule write access required",
                            systemImage: "lock.shield",
                            description: Text("Close this review and restore schedule write access before saving the task.")
                        )
                        .padding(AidenSpacing.l)
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                        .background(pageBackground.ignoresSafeArea())
                        .navigationTitle("Review task")
                        .navigationBarTitleDisplayMode(.inline)
                        .toolbar {
                            ToolbarItem(placement: .cancellationAction) { Button("Close") { isReviewing = false } }
                        }
                    }
                }
                .alert("Scheduled tasks", isPresented: Binding(
                    get: { model.presentedError != nil },
                    set: { if !$0 { model.presentedError = nil } }
                )) { Button("OK") { model.presentedError = nil } } message: {
                    Text(model.presentedError ?? "")
                }
            }
            .onChange(of: model.canManageSchedules) { _, canManage in
                if !canManage {
                    preview.drop()
                    isReviewing = false
                }
            }
            .onChange(of: model.hasCurrentMcpInventory) { _, hasInventory in
                if !hasInventory, task?.usesLegacyInheritedMcpAccess == true {
                    preview.drop()
                    isReviewing = false
                }
            }
        }
    }
}

struct AidenScheduledSettingsView: View {
    @Environment(\.aidenPalette) private var palette
    @Bindable var model: AidenScheduledTasksModel
    @Environment(\.dismiss) private var dismiss
    @State private var enabled = true
    @State private var mode: AidenScheduledTaskMode = .llm
    @State private var permission: AidenScheduledTaskPermission = .readOnly
    @State private var mcpEnabled = false
    @State private var notify = true
    @State private var timezone = TimeZone.current.identifier

    private var trimmedTimezone: String {
        timezone.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    var body: some View {
        let cardFill = AidenSettingsTokens.cardFill(palette)
        let pageBackground = AidenSettingsTokens.pageBackground(palette)
        NavigationStack {
            Group {
                if model.canManageSchedules {
                    Form {
                        Section("Global") {
                            Toggle("Scheduled tasks enabled", isOn: $enabled)
                                .aidenSwitchStyle()
                            Picker("Default mode", selection: $mode) { ForEach(AidenScheduledTaskMode.allCases, id: \.self) { Text($0.title).tag($0) } }
                            Picker("Default permission", selection: $permission) { ForEach(AidenScheduledTaskPermission.allCases, id: \.self) { Text($0.title).tag($0) } }
                            Toggle("Enable connectors by default", isOn: $mcpEnabled)
                                .aidenSwitchStyle()
                            Toggle("Default notifications", isOn: $notify)
                                .aidenSwitchStyle()
                            LabeledContent("Default timezone") {
                                TextField("America/New_York", text: $timezone)
                                    .multilineTextAlignment(.trailing)
                                    .textInputAutocapitalization(.never)
                                    .autocorrectionDisabled()
                            }
                        }
                        .listRowBackground(cardFill)
                        Section { Text("Disabling scheduled tasks stops active scheduled work without deleting task definitions.") }
                            .listRowBackground(cardFill)
                    }
                    .scrollContentBackground(.hidden)
                    .background(pageBackground.ignoresSafeArea())
                } else {
                    ContentUnavailableView(
                        "Schedule write access required",
                        systemImage: "lock.shield",
                        description: Text("Settings are hidden because this paired device cannot change scheduled tasks.")
                    )
                    .padding(AidenSpacing.l)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .background(pageBackground.ignoresSafeArea())
                }
            }
            .navigationTitle("Task settings")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save") {
                        Task {
                            if await model.updateSettings(AidenScheduledSettingsMutation(
                                enabled: enabled, defaultMode: mode, defaultPermission: permission,
                                defaultMcpEnabled: mcpEnabled, defaultNotify: notify, defaultTimezone: trimmedTimezone
                            )) { dismiss() }
                        }
                    }
                    .disabled(
                        !model.canManageSchedules
                            || !model.isConnected
                            || model.isMutating
                            || trimmedTimezone.isEmpty
                    )
                }
            }
            .alert("Scheduled tasks", isPresented: Binding(
                get: { model.presentedError != nil },
                set: { if !$0 { model.presentedError = nil } }
            )) { Button("OK") { model.presentedError = nil } } message: {
                Text(model.presentedError ?? "")
            }
            .task {
                guard model.canManageSchedules else { return }
                if let settings = model.settings {
                    enabled = settings.enabled; mode = settings.defaultMode
                    permission = settings.defaultPermission; notify = settings.defaultNotify
                    mcpEnabled = settings.defaultMcpEnabled
                    let loadedTimezone = settings.defaultTimezone.trimmingCharacters(in: .whitespacesAndNewlines)
                    timezone = loadedTimezone.isEmpty ? TimeZone.current.identifier : loadedTimezone
                }
            }
            .onChange(of: model.canManageSchedules) { _, canManage in
                if !canManage { dismiss() }
            }
        }
    }
}
