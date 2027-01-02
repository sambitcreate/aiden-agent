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
    /// Whether the tasks are known, from the computer or from what was saved
    /// here. Until then, none on the page doesn't mean there are none.
    private(set) var hasRead = false
    /// Why the list couldn't be read, while there is none to show.
    private(set) var loadFailure: String?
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

    private var connectionState: AidenRemoteConnectionState? {
        machine == nil ? coordinator.connectionState : pickedConnection?.connectionState
    }
    var isConnected: Bool { connectionState == .connected && activationContext.map(coordinator.holds) == true }
    /// Down, and not on its way up. A page that is still connecting says nothing.
    var isOffline: Bool { !isConnected && connectionState != .connecting }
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

    /// Where a task runs, in words. Nil while this phone holds no workspaces to look it up in.
    func workspaceName(_ workspaceID: String?) -> String? {
        guard let workspaceID else { return String(localized: "No workspace") }
        let workspaces = (machine == nil ? coordinator.workspaces : pickedConnection?.workspaces) ?? []
        guard canReadSchedules, !workspaces.isEmpty else { return nil }
        return workspaces.first { $0.id == workspaceID }?.name ?? String(localized: "Unavailable workspace")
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
            hasRead = true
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
                hasRead = true
                loadFailure = nil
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
            guard !aidenIsCancellation(error) else { return }
            if hasRead { presentedError = error.localizedDescription } else { loadFailure = error.localizedDescription }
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
        hasRead = false
        loadFailure = nil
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
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Bindable var model: AidenScheduledTasksModel
    let taskId: String
    @State private var runs = AidenComputerReadingModel<[AidenScheduledRun]>()
    @State private var openRunID: String?
    @State private var isEditing = false
    @State private var isConfirmingDelete = false
    @State private var isConfirmingRun = false
    @State private var isRunning = false
    @Environment(\.dismiss) private var dismiss

    private var task: AidenScheduledTask? {
        guard model.canReadSchedules else { return nil }
        return model.tasks.first { $0.id == taskId }
    }

    private var canChange: Bool { model.canManageSchedules && model.isConnected && !model.isMutating }

    var body: some View {
        AidenLargeTitlePage("\(task?.name ?? String(localized: "Task"))") {
            if !model.canReadSchedules {
                AidenPlainNotice(
                    "Schedule access required",
                    message: String(localized: "Schedule read access was removed. Task details and cached run history are hidden.")
                )
            } else if let task {
                if let prompt = task.prompt {
                    Text(verbatim: prompt)
                        .aidenType(.rowTitle)
                        .foregroundStyle(palette.foreground)
                        .textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(.horizontal, AidenSettingsTokens.captionHPadding)
                }
                timing(task)
                details(task)
                pastRuns
                if model.canManageSchedules {
                    AidenDangerTextRow("Delete task") { isConfirmingDelete = true }
                        .disabled(!canChange)
                }
            } else {
                AidenPlainNotice("Task removed")
            }
        }
        .aidenAnimation(.change, value: task)
        .aidenAnimation(.change, value: note)
        .aidenAnimation(.change, value: runs.value)
        .aidenAnimation(.change, value: runs.failure)
        .aidenBottomActionBar {
            if task != nil, model.canManageSchedules {
                AidenBusyButton("Run now", isBusy: isRunning) { isConfirmingRun = true }
                    .disabled(!canChange)
            }
        }
        .toolbar {
            if let task, model.canManageSchedules {
                ToolbarItem(placement: .primaryAction) {
                    Button("Edit") { isEditing = true }
                        .disabled(!canChange || !task.canBeginEdit(hasCurrentMcpInventory: model.hasCurrentMcpInventory))
                }
            }
        }
        .refreshable {
            await model.load()
            await loadRuns()
        }
        .sheet(isPresented: $isEditing) {
            if let task, task.canBeginEdit(hasCurrentMcpInventory: model.hasCurrentMcpInventory) {
                AidenScheduledTaskEditor(model: model, task: task) { isEditing = false }
            } else {
                NavigationStack {
                    AidenLargeTitlePage("Edit task") {
                        AidenPlainNotice(
                            "Connector list required",
                            message: String(localized: "Refresh scheduled tasks before editing this legacy task so Aiden can freeze its exact connector access.")
                        )
                    }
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
        .aidenConfirmCover(isPresented: isConfirmingRun, onDismiss: { isConfirmingRun = false }) {
            AidenConfirmCard(
                title: "Run this task now?",
                message: "Aiden Agent owns the run. It continues if this phone disconnects.",
                confirmTitle: "Run now",
                isDestructive: false,
                onCancel: { isConfirmingRun = false },
                onConfirm: runNow
            )
        }
        .aidenConfirmCover(isPresented: isConfirmingDelete, onDismiss: { isConfirmingDelete = false }) {
            AidenConfirmCard(
                title: "Delete \(task?.name ?? String(localized: "this task"))?",
                message: "It won't run again. This can't be undone.",
                confirmTitle: "Delete task",
                onCancel: { isConfirmingDelete = false },
                onConfirm: delete
            )
        }
        .task(id: model.isConnected) { await loadRuns() }
        .onChange(of: model.canReadSchedules) { _, canRead in
            if !canRead { closeEverything() }
        }
        .onChange(of: model.canWriteSchedules) { _, canWrite in
            if !canWrite { closeEverything() }
        }
        .onChange(of: model.hasCurrentMcpInventory) { _, hasInventory in
            if !hasInventory, task?.usesLegacyInheritedMcpAccess == true {
                isEditing = false
            }
        }
    }

    private func timing(_ task: AidenScheduledTask) -> some View {
        let isOn = model.isEnabled(task)
        return VStack(alignment: .leading, spacing: AidenSpacing.s) {
            AidenGroupedCard {
                if task.running {
                    AidenSettingsRow(title: "Now", accessory: .status("Running", tone: .working))
                }
                AidenSettingsRow(
                    title: "Runs",
                    accessory: .value("\(AidenScheduledTaskPresentation.cadence(schedule: task.schedule))")
                )
                AidenSettingsRow(title: "Next", accessory: .value(next(task, isOn: isOn)))
                if let place = model.workspaceName(task.workspaceId) {
                    AidenSettingsRow(title: "Where", accessory: .value("\(place)"))
                }
                if model.canManageSchedules {
                    AidenSettingsRow(
                        title: "On",
                        accessory: .toggle(Binding(
                            get: { model.isEnabled(task) },
                            set: { value in Task { await model.setEnabled(task, value) } }
                        ))
                    )
                    .disabled(!canChange)
                } else {
                    AidenSettingsRow(title: "Status", accessory: .value(isOn ? "Active" : "Paused"))
                }
            }
            if let note {
                AidenCardListNote("\(note)")
                    .padding(.horizontal, AidenSettingsTokens.captionHPadding)
                    .transition(.aidenArrive(reduceMotion: reduceMotion))
            }
        }
    }

    private func next(_ task: AidenScheduledTask, isOn: Bool) -> LocalizedStringKey {
        guard isOn else { return "Paused" }
        return task.nextRunAt.map { "\(AidenScheduledTaskPresentation.moment($0))" } ?? "Not scheduled"
    }

    private func details(_ task: AidenScheduledTask) -> some View {
        AidenSettingsSection(
            "Details",
            footer: task.usesLegacyInheritedMcpAccess && model.canWriteSchedules && !model.hasCurrentMcpInventory
                ? "Editing is unavailable until Aiden refreshes the enabled connectors." : nil
        ) {
            AidenSettingsRow(title: "Mode", accessory: .value("\(task.mode.title)"))
            AidenSettingsRow(title: "Access", accessory: .value("\(task.permission.title)"))
            if let mcpAccessSummary = task.mcpAccessSummary {
                AidenSettingsRow(title: "Connectors", accessory: .value("\(mcpAccessSummary)"))
            }
            AidenSettingsRow(title: "Time zone", accessory: .value("\(task.timezone)"))
        }
    }

    private var pastRuns: some View {
        VStack(alignment: .leading, spacing: AidenSpacing.xs) {
            AidenSectionCaption("Past runs")
            if let failure = runs.failure, !runs.isLoading {
                AidenLoadFailureLine("Couldn't load past runs.", reason: failure) { await loadRuns() }
            }
            if let listed = runs.value {
                if listed.isEmpty {
                    Text("No completed runs yet.")
                        .aidenType(.control)
                        .foregroundStyle(palette.secondary)
                        .padding(.horizontal, AidenSettingsTokens.captionHPadding)
                        .frame(minHeight: AidenSettingsTokens.minimumHitSize)
                }
                AidenRuledRows {
                    ForEach(listed) { run in
                        AidenScheduledRunRow(run: run, isOpen: openRunID == run.id) {
                            withAidenMotion(.change, reduceMotion: reduceMotion) {
                                openRunID = openRunID == run.id ? nil : run.id
                            }
                        }
                    }
                }
            } else if runs.failure == nil || runs.isLoading {
                ForEach(0..<2, id: \.self) { index in
                    AidenSkeletonRow(showsIcon: false, titleWidth: [0.42, 0.5][index])
                        .padding(.horizontal, AidenSettingsTokens.captionHPadding - AidenSettingsTokens.rowHPadding)
                        .accessibilityHidden(index > 0)
                }
            }
        }
    }

    private var note: String? {
        guard model.isConnected else {
            return model.isOffline ? String(localized: "Offline. You can change this task once the computer is back.") : nil
        }
        if !model.canWriteSchedules {
            return String(localized: "View only — schedule write access is required to run, pause, edit, or delete this task.")
        }
        if model.settings?.enabled == false { return String(localized: "Scheduled tasks are off on this computer, so this one doesn't run.") }
        return model.outcomeMessage
    }

    private func closeEverything() {
        isEditing = false
        isConfirmingDelete = false
        isConfirmingRun = false
    }

    private func runNow() {
        isConfirmingRun = false
        guard model.canManageSchedules, let task else { return }
        isRunning = true
        Task {
            await model.run(task)
            isRunning = false
            await loadRuns()
        }
    }

    private func delete() {
        isConfirmingDelete = false
        guard model.canManageSchedules, let task else { return }
        Task { if await model.remove(task) { dismiss() } }
    }

    private func loadRuns() async {
        guard let task else { return }
        await runs.load(from: task.id) { try await model.runs(task) }
    }
}

/// A finished run: when it was, and what it said in one line. Opened, all of it.
private struct AidenScheduledRunRow: View {
    let run: AidenScheduledRun
    let isOpen: Bool
    let onToggle: () -> Void

    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion

    var body: some View {
        let status = AidenScheduledTaskPresentation.status(of: run)
        let row = AidenTextRow(
            title: AidenScheduledTaskPresentation.moment(run.startedAt),
            status: status,
            detail: isOpen ? nil : run.summary ?? (status == nil ? String(localized: "Nothing to report") : nil)
        )
        VStack(alignment: .leading, spacing: 0) {
            if let summary = run.summary {
                Button(action: onToggle) { row }
                    .buttonStyle(AidenTextRowButtonStyle())
                    .accessibilityValue(isOpen ? Text("Expanded") : Text("Collapsed"))
                if isOpen {
                    Text(verbatim: summary)
                        .aidenType(.control)
                        .foregroundStyle(palette.foreground)
                        .textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(.horizontal, AidenSpacing.s)
                        .padding(.bottom, AidenSpacing.m)
                        .transition(.aidenArrive(reduceMotion: reduceMotion))
                }
            } else {
                row
            }
        }
        .padding(.horizontal, -AidenSpacing.xs)
    }
}

/// A page's words when this phone may no longer change scheduled tasks.
private struct AidenScheduledWriteNotice: View {
    let message: String

    var body: some View {
        AidenPlainNotice("Schedule write access required", message: message)
    }
}

/// New task and Edit task: what Aiden does, when and where, then a review
/// before anything is saved.
struct AidenScheduledTaskEditor: View {
    private enum Page: Hashable { case workspace, script, model, review }
    private enum Field { case name, prompt, timezone, cron }

    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?
    @Bindable var model: AidenScheduledTasksModel
    let task: AidenScheduledTask?
    let onSaved: () -> Void
    @State private var draft: AidenScheduledTaskDraft
    @State private var cadence: AidenScheduledCadence
    @State private var showsMore: Bool
    @State private var preview = AidenScheduledPreviewModel()
    @State private var page: Page?
    @FocusState private var field: Field?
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
        _draft = State(initialValue: initialDraft)
        _cadence = State(initialValue: AidenScheduledCadence.parse(cron: initialDraft.schedule))
        // What the task already sets is never behind a closed line.
        _showsMore = State(
            initialValue: initialDraft.mode == .script || !initialDraft.mcpServerIds.isEmpty
                || task?.usesLegacyInheritedMcpAccess == true || initialDraft.timezone != defaultTimezone
        )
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
            set: { choose($0, for: \.providerId) }
        )
    }

    private var modelPickerSelection: Binding<String?> {
        Binding(
            get: {
                models.contains { $0.id == draft.modelId } ? draft.modelId : nil
            },
            set: { choose($0, for: \.modelId) }
        )
    }

    private func choose(_ id: String?, for choice: WritableKeyPath<AidenScheduledTaskDraft, String?>) {
        if draft[keyPath: choice] != id { haptics?.play(.selection) }
        withAidenMotion(.change, reduceMotion: reduceMotion) { draft[keyPath: choice] = id }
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
                draft.schedule = cadence.cronExpression
            }
        )
    }

    private func cadenceBinding<Value>(_ part: WritableKeyPath<AidenScheduledCadence, Value>) -> Binding<Value> {
        Binding(
            get: { cadence[keyPath: part] },
            set: {
                cadence[keyPath: part] = $0
                draft.schedule = cadence.cronExpression
            }
        )
    }

    /// A custom schedule starts from the one it replaces.
    private var kindBinding: Binding<AidenScheduledCadence.Kind> {
        Binding(
            get: { cadence.kind },
            set: { kind in
                if kind == .custom { cadence.customCron = draft.schedule }
                withAidenMotion(.change, reduceMotion: reduceMotion) { cadence.kind = kind }
                draft.schedule = cadence.cronExpression
            }
        )
    }

    private func loadPreview() {
        field = nil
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
        NavigationStack {
            AidenLargeTitlePage(task == nil ? "New task" : "Edit task") {
                if model.canManageSchedules {
                    fields
                } else {
                    AidenScheduledWriteNotice(
                        message: String(localized: "Task fields are hidden because this paired device no longer has permission to manage scheduled tasks.")
                    )
                }
            }
            .scrollDismissesKeyboard(.interactively)
            .aidenAnimation(.change, value: draft.mode)
            .aidenAnimation(.change, value: draft.permission)
            .aidenAnimation(.change, value: preview.dates)
            .aidenBottomActionBar {
                if model.canManageSchedules {
                    VStack(alignment: .leading, spacing: AidenSpacing.s) {
                        if pinsProblem, let problem = reviewValidationMessage { note(problem) }
                        Button("Review") { page = .review }
                            .buttonStyle(AidenCapsuleButtonStyle(kind: .primary, fullWidth: true))
                            .disabled(reviewValidationMessage != nil)
                    }
                    .aidenAnimation(.change, value: reviewValidationMessage)
                }
            }
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
            }
            .navigationDestination(item: $page) { page in
                switch page {
                case .workspace: workspacePage
                case .script: scriptPage
                case .model: modelPage
                case .review: reviewPage
                }
            }
            .alert("Scheduled tasks", isPresented: Binding(
                get: { model.presentedError != nil && page != .review },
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
            .onChange(of: model.canManageSchedules) { _, canManage in
                if !canManage {
                    preview.drop()
                    page = nil
                }
            }
            .onChange(of: model.hasCurrentMcpInventory) { _, hasInventory in
                if !hasInventory, task?.usesLegacyInheritedMcpAccess == true {
                    preview.drop()
                    page = nil
                }
            }
        }
        .onDisappear {
            preview.drop()
            model.presentedError = nil
        }
        .interactiveDismissDisabled(model.isMutating)
    }

    // MARK: The task

    /// The largest text would push the fields off the screen from the bar.
    private var pinsProblem: Bool { !dynamicTypeSize.isAccessibilitySize }

    private func note(_ text: String) -> some View {
        AidenCardListNote("\(text)")
            .padding(.horizontal, AidenSettingsTokens.captionHPadding)
    }

    @ViewBuilder private var fields: some View {
        AidenLabeledField("Name") {
            TextField("Name", text: $draft.name, prompt: Text("Daily repository brief"))
                .accessibilityLabel("Name")
                .focused($field, equals: .name)
                .submitLabel(draft.mode == .llm ? .next : .done)
                .onSubmit { field = draft.mode == .llm ? .prompt : nil }
        }
        if draft.mode == .llm {
            AidenLabeledField("What should Aiden do?") {
                TextField(
                    "Prompt", text: $draft.prompt,
                    prompt: Text("Summarize unread Git changes and highlight anything risky."), axis: .vertical
                )
                .lineLimit((dynamicTypeSize.isAccessibilitySize ? 5 : 3)...10)
                .accessibilityLabel("Prompt")
                .focused($field, equals: .prompt)
            }
        } else {
            AidenSettingsSection(footer: "Only scripts inventoried by Aiden Agent can be selected. The phone never sends a path.") {
                AidenSettingsRow(title: "Aiden script", accessory: .valueChevron("\(draft.scriptId == nil ? String(localized: "Choose a script") : selectedScriptName)")) {
                    page = .script
                }
            }
        }
        schedule
        if cadence.kind == .custom {
            AidenLabeledField("Cron schedule") {
                TextField("Cron schedule", text: cadenceBinding(\.customCron), prompt: Text(verbatim: "0 9 * * 1-5"))
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .monospaced()
                    .accessibilityLabel("Custom cron schedule")
                    .focused($field, equals: .cron)
                    .submitLabel(.done)
            }
            .transition(.aidenArrive(reduceMotion: reduceMotion))
        }
        nextRuns
        more
        if !pinsProblem, let problem = reviewValidationMessage { note(problem) }
    }

    private var schedule: some View {
        AidenSettingsSection(
            footer: "Enabled tasks run on your computer while Aiden is open. Full permission can edit files and run commands without asking."
        ) {
            AidenSettingsMenuRow(title: "Repeats", selection: kindBinding, options: AidenScheduledCadence.Kind.allCases, label: \.title)
            switch cadence.kind {
            case .minutes:
                AidenScheduledControlRow {
                    Stepper(value: cadenceBinding(\.intervalMinutes), in: 2...59) {
                        Text("Every \(cadence.intervalMinutes) minutes").aidenValueTransition(Double(cadence.intervalMinutes))
                    }
                }
            case .hourly:
                AidenSettingsMenuRow(title: "Minute", selection: cadenceBinding(\.minute), options: minuteChoices, label: Self.minuteTitle)
            case .daily, .weekdays:
                timeRow
            case .weekly:
                AidenSettingsMenuRow(
                    title: "Day", selection: cadenceBinding(\.weekday), options: AidenScheduledCadence.weekdayNames.map(\.day)
                ) { day in AidenScheduledCadence.weekdayNames.first { $0.day == day }?.title ?? "" }
                timeRow
            case .monthly:
                AidenScheduledControlRow {
                    Stepper(value: cadenceBinding(\.dayOfMonth), in: 1...31) {
                        Text("Day \(cadence.dayOfMonth) of month").aidenValueTransition(Double(cadence.dayOfMonth))
                    }
                }
                timeRow
            case .custom:
                EmptyView()
            }
            AidenSettingsRow(title: "Where", accessory: .valueChevron("\(selectedWorkspaceName)")) { page = .workspace }
            if draft.mode == .llm {
                AidenSettingsMenuRow(title: "Access", selection: $draft.permission, options: AidenScheduledTaskPermission.allCases, label: \.title)
                AidenSettingsRow(title: "Model", accessory: .valueChevron("\(modelValue)")) { page = .model }
            } else {
                AidenSettingsRow(title: "Access", subtitle: "A script always has full access.", accessory: .value("\(draft.permission.title)"))
            }
            AidenSettingsRow(title: "Notify after runs", accessory: .toggle($draft.notify))
        }
    }

    private var timeRow: some View {
        AidenScheduledControlRow {
            DatePicker(selection: scheduleTimeBinding, displayedComponents: .hourAndMinute) { Text("Time") }
        }
    }

    private var minuteChoices: [Int] {
        let quarters = [0, 15, 30, 45]
        return quarters.contains(cadence.minute) ? quarters : quarters + [cadence.minute]
    }

    private static func minuteTitle(_ minute: Int) -> String {
        switch minute {
        case 0: String(localized: "At the start of the hour")
        case 1: String(localized: "1 minute past")
        default: String(localized: "\(minute) minutes past")
        }
    }

    private var modelValue: String {
        let chosen = selectedModel?.label ?? selectedProvider?.label ?? String(localized: "App default")
        return currentHiddenModel == nil && currentHiddenProvider == nil ? chosen : String(localized: "\(chosen) · Hidden")
    }

    private var nextRuns: some View {
        AidenGroupedCard {
            if preview.dates.isEmpty {
                AidenSettingsRow(
                    title: "Preview next runs",
                    subtitle: "\(AidenScheduledTaskPresentation.cadence(schedule: draft.schedule))",
                    accessory: preview.isLoading ? .loadingToggle : .none,
                    action: loadPreview
                )
                .disabled(!canPreviewSchedule)
            } else {
                ForEach(preview.dates, id: \.self) { date in
                    AidenSettingsRow(title: "\(AidenScheduledTaskPresentation.moment(date))")
                }
            }
        }
    }

    // MARK: More options

    @ViewBuilder private var more: some View {
        AidenQuietLine(String(localized: "More options"), isExpanded: showsMore) {
            withAidenMotion(.change, reduceMotion: reduceMotion) { showsMore.toggle() }
        }
        .padding(.horizontal, AidenSettingsTokens.captionHPadding)
        if showsMore {
            Group {
                AidenGroupedCard {
                    AidenSettingsMenuRow(title: "Mode", selection: $draft.mode, options: AidenScheduledTaskMode.allCases, label: \.title)
                }
                AidenLabeledField("Time zone") {
                    TextField("Time zone", text: $draft.timezone, prompt: Text(verbatim: "America/New_York"))
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .accessibilityLabel("Time zone")
                        .focused($field, equals: .timezone)
                        .submitLabel(.done)
                }
                if draft.mode == .llm,
                   !model.mcpServers.isEmpty || !draft.mcpServerIds.isEmpty || task?.usesLegacyInheritedMcpAccess == true {
                    connectors
                }
            }
            .transition(.aidenArrive(reduceMotion: reduceMotion))
        }
    }

    private var connectors: some View {
        AidenSettingsSection("Connectors", footer: "\(connectorNotes)") {
            ForEach(model.mcpServers) { server in
                AidenSettingsRow(title: "\(server.name)", accessory: .toggle(connectorBinding(server.id)))
                    .disabled(
                        !draft.mcpServerIds.contains(server.id)
                            && draft.mcpServerIds.count >= AidenScheduledTaskDraft.maximumMcpServerCount
                    )
            }
            ForEach(unavailableSelectedMcpServerIDs, id: \.self) { serverID in
                AidenSettingsRow(title: "Unavailable connection", subtitle: "\(serverID)", accessory: .toggle(connectorBinding(serverID)))
            }
        }
    }

    private func connectorBinding(_ id: String) -> Binding<Bool> {
        Binding(
            get: { draft.mcpServerIds.contains(id) },
            set: { draft.setMcpServer(id: id, selected: $0) }
        )
    }

    private var connectorNotes: String {
        var notes: [String] = []
        if task?.usesLegacyInheritedMcpAccess == true {
            notes.append(String(localized: "This legacy task inherits every enabled connector. Saving freezes access to the exact enabled connectors listed here."))
        }
        if model.mcpServers.isEmpty {
            notes.append(String(localized: "No connectors are currently enabled. Saving freezes this task with no connector access."))
        } else {
            notes.append(String(localized: "Turning one on gives the task full permission and no workspace."))
        }
        notes.append(String(localized: "Only enabled server names are shown. Connection details and credentials remain on your computer."))
        return notes.joined(separator: " ")
    }

    // MARK: Choices

    private var workspacePage: some View {
        List {
            Section {
                AidenRadioListRow(title: "No workspace", isSelected: draft.workspaceId == nil) { pick(nil, for: \.workspaceId) }
                    .aidenCardListRow()
                ForEach(model.workspaceChoices(keeping: draft.workspaceId)) { workspace in
                    AidenRadioListRow(title: "\(workspace.name)", isSelected: draft.workspaceId == workspace.id) {
                        pick(workspace.id, for: \.workspaceId)
                    }
                    .aidenCardListRow()
                }
            }
        }
        .aidenCardList()
        .navigationTitle("Where")
        .navigationBarTitleDisplayMode(.inline)
    }

    private var scriptPage: some View {
        List {
            Section {
                ForEach(model.scripts) { script in
                    AidenRadioListRow(title: "\(script.name)", isSelected: draft.scriptId == script.id) { pick(script.id, for: \.scriptId) }
                        .aidenCardListRow()
                }
            }
            if model.scripts.isEmpty {
                AidenPlainNotice("No scripts", message: String(localized: "Scripts inventoried by Aiden Agent show here."))
                    .aidenBareListRow()
            }
        }
        .aidenCardList()
        .navigationTitle("Aiden script")
        .navigationBarTitleDisplayMode(.inline)
    }

    /// One tap chooses and goes back, as a system picker's page does.
    private func pick(_ id: String?, for choice: WritableKeyPath<AidenScheduledTaskDraft, String?>) {
        draft[keyPath: choice] = id
        page = nil
    }

    private var modelPage: some View {
        List {
            Section {
                if let currentHiddenProvider {
                    LabeledContent("Current provider", value: "\(currentHiddenProvider.label) · Hidden")
                }
                Picker("Provider", selection: providerPickerSelection) {
                    Text("App default").tag(String?.none)
                    ForEach(providers) { provider in
                        Label {
                            Text(provider.label)
                        } icon: {
                            if !dynamicTypeSize.isAccessibilitySize {
                                AidenProviderIcon(
                                    providerID: provider.id,
                                    providerLabel: provider.label,
                                    artwork: provider.artwork,
                                    size: 16
                                )
                            }
                        }
                        .tag(Optional(provider.id))
                    }
                }
                .labelsHidden()
            } header: {
                choiceHeader("Provider")
            }
            .listRowBackground(AidenSettingsTokens.cardFill(palette))
            .listRowSeparatorTint(AidenSettingsTokens.separator(palette))
            if let currentHiddenModel {
                Section {
                    LabeledContent("Current model", value: "\(currentHiddenModel.label) · Hidden")
                }
                .listRowBackground(AidenSettingsTokens.cardFill(palette))
            }
            if !models.isEmpty {
                Section {
                    Picker("Model", selection: modelPickerSelection) {
                        Text("App default").tag(String?.none)
                        ForEach(models) { candidate in
                            Text(candidate.label).tag(Optional(candidate.id))
                        }
                    }
                    .labelsHidden()
                } header: {
                    choiceHeader("Model")
                }
                .listRowBackground(AidenSettingsTokens.cardFill(palette))
                .listRowSeparatorTint(AidenSettingsTokens.separator(palette))
            }
        }
        .pickerStyle(.inline)
        .aidenType(.rowTitle)
        .foregroundStyle(palette.foreground)
        .tint(palette.foreground)
        .aidenCardList()
        .navigationTitle("Model")
        .navigationBarTitleDisplayMode(.inline)
    }

    private func choiceHeader(_ title: LocalizedStringKey) -> some View {
        Text(title)
            .aidenType(.sectionCaption)
            .foregroundStyle(palette.secondary)
            .textCase(nil)
    }

    // MARK: Review

    private var reviewPage: some View {
        AidenLargeTitlePage("Review task") {
            if model.canManageSchedules {
                VStack(alignment: .leading, spacing: AidenSpacing.s) {
                    Text(verbatim: draft.name.trimmingCharacters(in: .whitespacesAndNewlines))
                        .aidenType(.rowTitle)
                        .fontWeight(.semibold)
                        .accessibilityAddTraits(.isHeader)
                    if draft.mode == .llm {
                        Text(verbatim: draft.prompt.trimmingCharacters(in: .whitespacesAndNewlines))
                            .aidenType(.rowTitle)
                    }
                }
                .foregroundStyle(palette.foreground)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, AidenSettingsTokens.captionHPadding)
                reviewCard
                if dynamicTypeSize.isAccessibilitySize {
                    unattendedNotice.padding(.horizontal, AidenSettingsTokens.captionHPadding)
                }
            } else {
                AidenScheduledWriteNotice(
                    message: String(localized: "Close this review and restore schedule write access before saving the task.")
                )
            }
        }
        .aidenBottomActionBar {
            if model.canManageSchedules {
                VStack(alignment: .leading, spacing: AidenSpacing.s) {
                    if let refusal = model.presentedError {
                        AidenRefusalText(refusal)
                    } else if model.isOffline {
                        note(String(localized: "Offline. You can save this once the computer is back."))
                    }
                    // Beside the button it's about; the largest text sizes need the room for the page.
                    if !dynamicTypeSize.isAccessibilitySize { unattendedNotice }
                    AidenBusyButton(task == nil ? "Create task" : "Save", isBusy: model.isMutating) {
                        Task { if await model.save(draft, replacing: task) { onSaved(); dismiss() } }
                    }
                    .disabled(!model.isConnected || reviewValidationMessage != nil || model.isMutating)
                }
                .aidenAnimation(.change, value: model.presentedError)
                .aidenAnimation(.change, value: model.isOffline)
            }
        }
        .onDisappear { model.presentedError = nil }
    }

    private var unattendedNotice: some View {
        Text("Confirm only if this unattended work should run on your computer while the phone is disconnected.")
            .aidenType(.control)
            .foregroundStyle(palette.foreground)
            .fixedSize(horizontal: false, vertical: true)
    }

    private var reviewCard: some View {
        AidenGroupedCard {
            AidenSettingsRow(title: "Runs", accessory: .value("\(AidenScheduledTaskPresentation.cadence(schedule: draft.schedule))"))
            AidenSettingsRow(title: "Time zone", accessory: .value("\(draft.timezone)"))
            AidenSettingsRow(title: "Where", accessory: .value("\(selectedWorkspaceName)"))
            AidenSettingsRow(title: "Mode", accessory: .value("\(draft.mode.title)"))
            AidenSettingsRow(
                title: "Access",
                subtitle: draft.permission == .full ? "Can edit files and run commands without asking" : nil,
                accessory: .value("\(draft.permission.title)")
            )
            if draft.mode == .llm {
                AidenSettingsRow(title: "Provider", accessory: .value("\(selectedProvider?.label ?? String(localized: "App default"))"))
                AidenSettingsRow(title: "Model", accessory: .value("\(selectedModel?.label ?? String(localized: "App default"))"))
                AidenSettingsRow(title: "Connectors", accessory: .value("\(draft.mcpAccessReviewSummary(currentMcpServers: model.mcpServers))"))
            } else {
                AidenSettingsRow(title: "Script", accessory: .value("\(selectedScriptName)"))
            }
            AidenSettingsRow(title: "Notify after runs", accessory: .value(draft.notify ? "On" : "Off"))
        }
    }
}

/// A card row that is a system control with its own label (a date, a stepper).
private struct AidenScheduledControlRow<Control: View>: View {
    @ViewBuilder let control: () -> Control
    @Environment(\.aidenPalette) private var palette

    var body: some View {
        control()
            .aidenType(.rowTitle)
            .foregroundStyle(palette.foreground)
            .padding(.horizontal, AidenSettingsTokens.rowHPadding)
            .frame(minHeight: AidenSettingsTokens.rowMinHeight)
            .aidenSeparatorInset(hasIcon: false)
    }
}

/// Whether scheduled work runs on this computer at all, and what a new task starts from.
struct AidenScheduledSettingsView: View {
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
        NavigationStack {
            AidenLargeTitlePage("Task settings") {
                if model.canManageSchedules {
                    AidenGroupedCard(footer: "Disabling scheduled tasks stops active scheduled work without deleting task definitions.") {
                        AidenSettingsRow(title: "Scheduled tasks enabled", accessory: .toggle($enabled))
                    }
                    AidenSettingsSection("Defaults for new tasks") {
                        AidenSettingsMenuRow(title: "Mode", selection: $mode, options: AidenScheduledTaskMode.allCases, label: \.title)
                        AidenSettingsMenuRow(title: "Access", selection: $permission, options: AidenScheduledTaskPermission.allCases, label: \.title)
                        AidenSettingsRow(title: "Connectors", accessory: .toggle($mcpEnabled))
                        AidenSettingsRow(title: "Notify after runs", accessory: .toggle($notify))
                    }
                    AidenLabeledField("Time zone") {
                        TextField("Time zone", text: $timezone, prompt: Text(verbatim: "America/New_York"))
                            .textInputAutocapitalization(.never)
                            .autocorrectionDisabled()
                            .accessibilityLabel("Default time zone")
                            .submitLabel(.done)
                    }
                } else {
                    AidenScheduledWriteNotice(
                        message: String(localized: "Settings are hidden because this paired device cannot change scheduled tasks.")
                    )
                }
            }
            .scrollDismissesKeyboard(.interactively)
            .aidenBottomActionBar {
                if model.canManageSchedules {
                    VStack(alignment: .leading, spacing: AidenSpacing.s) {
                        if let refusal = model.presentedError { AidenRefusalText(refusal) }
                        AidenBusyButton("Save", isBusy: model.isMutating) { Task { await save() } }
                            .disabled(!model.isConnected || model.isMutating || trimmedTimezone.isEmpty)
                    }
                    .aidenAnimation(.change, value: model.presentedError)
                }
            }
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
            }
            .interactiveDismissDisabled(model.isMutating)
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
            .onDisappear { model.presentedError = nil }
        }
    }

    private func save() async {
        if await model.updateSettings(AidenScheduledSettingsMutation(
            enabled: enabled, defaultMode: mode, defaultPermission: permission,
            defaultMcpEnabled: mcpEnabled, defaultNotify: notify, defaultTimezone: trimmedTimezone
        )) { dismiss() }
    }
}
