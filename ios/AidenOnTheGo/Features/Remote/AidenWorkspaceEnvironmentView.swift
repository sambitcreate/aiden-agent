import CryptoKit
import Foundation
import Observation
import SwiftUI

actor AidenWorkspaceEnvironmentCache {
    struct Snapshot: Codable, Equatable, Sendable {
        var index: AidenWorkspaceFileIndex
        var documents: [String: AidenWorkspaceFileDocument]
        var updatedAt: Date
    }

    private struct CacheKey: Hashable {
        let instanceId: String
        let workspaceId: String
    }

    static let shared = AidenWorkspaceEnvironmentCache()
    private static let maxMemoryEntries = 8
    private static let maxMemoryBytes = 12 * 1_048_576
    private let directory: URL
    private let maximumBytes = 8 * 1_048_576
    private var memorySnapshots: [CacheKey: (snapshot: Snapshot, byteCount: Int)] = [:]
    private var memoryAccessOrder: [CacheKey] = []
    private var memoryTotalBytes = 0

    init(directory: URL? = nil) {
        self.directory = directory ?? FileManager.default.urls(
            for: .cachesDirectory,
            in: .userDomainMask
        )[0].appending(path: "AidenWorkspaceEnvironment", directoryHint: .isDirectory)
    }

    func load(instanceId: String, workspaceId: String) -> Snapshot? {
        let key = CacheKey(instanceId: instanceId, workspaceId: workspaceId)
        if let cached = memorySnapshots[key] {
            touchMemoryEntry(key)
            return cached.snapshot
        }
        if let currentData = try? Data(contentsOf: file(instanceId: instanceId, workspaceId: workspaceId)),
           let current = try? JSONDecoder().decode(Snapshot.self, from: currentData) {
            rememberInMemory(current, byteCount: currentData.count, key: key)
            return current
        }
        let legacyURL = legacyFile(instanceId: instanceId, workspaceId: workspaceId)
        guard let legacyData = try? Data(contentsOf: legacyURL),
              let legacy = try? JSONDecoder().decode(Snapshot.self, from: legacyData) else { return nil }
        try? persist(legacy, instanceId: instanceId, workspaceId: workspaceId)
        try? FileManager.default.removeItem(at: legacyURL)
        if memorySnapshots[key] == nil {
            rememberInMemory(legacy, byteCount: legacyData.count, key: key)
        }
        return legacy
    }

    func store(
        index: AidenWorkspaceFileIndex,
        instanceId: String,
        workspaceId: String
    ) throws {
        let retained = load(instanceId: instanceId, workspaceId: workspaceId)?.documents ?? [:]
        let documents: [String: AidenWorkspaceFileDocument]
        if index.directoryPath != nil {
            documents = retained
        } else {
            let idByPath = Dictionary(
                uniqueKeysWithValues: index.entries.lazy.filter { $0.kind == .file }.map { ($0.displayPath, $0.id) }
            )
            var remapped: [String: AidenWorkspaceFileDocument] = [:]
            for (id, document) in retained {
                guard let currentID = idByPath[document.displayPath] else { continue }
                remapped[currentID] = currentID == id ? document : AidenWorkspaceFileDocument(
                    id: currentID,
                    displayPath: document.displayPath,
                    content: document.content,
                    version: document.version,
                    truncated: document.truncated,
                    warning: document.warning
                )
            }
            documents = remapped
        }
        try persist(
            Snapshot(
                index: index,
                documents: documents,
                updatedAt: Date()
            ),
            instanceId: instanceId,
            workspaceId: workspaceId
        )
    }

    func remove(instanceId: String, workspaceId: String) {
        invalidateMemoryEntry(CacheKey(instanceId: instanceId, workspaceId: workspaceId))
        try? FileManager.default.removeItem(at: file(instanceId: instanceId, workspaceId: workspaceId))
        try? FileManager.default.removeItem(at: legacyFile(instanceId: instanceId, workspaceId: workspaceId))
    }

    func purge(instanceId: String, knownWorkspaceIds: Set<String> = []) {
        memorySnapshots = memorySnapshots.filter { $0.key.instanceId != instanceId }
        memoryAccessOrder.removeAll { $0.instanceId == instanceId }
        memoryTotalBytes = memorySnapshots.values.reduce(0) { $0 + $1.byteCount }
        let instanceDirectory = directory.appending(
            path: instanceDigest(instanceId),
            directoryHint: .isDirectory
        )
        try? FileManager.default.removeItem(at: instanceDirectory)
        // The legacy flat format encoded instance + workspace identity in its
        // filename but not its payload. Delete only names attributable from a
        // known workspace snapshot; never erase another desktop's unknown cache.
        for workspaceId in knownWorkspaceIds {
            try? FileManager.default.removeItem(
                at: legacyFile(instanceId: instanceId, workspaceId: workspaceId)
            )
        }
    }

    func store(
        document: AidenWorkspaceFileDocument,
        instanceId: String,
        workspaceId: String
    ) throws {
        var snapshot = load(instanceId: instanceId, workspaceId: workspaceId) ?? Snapshot(
            index: AidenWorkspaceFileIndex(snapshotId: "cached-files", entries: [], truncated: false, maxEntries: 4_000, maxDepth: 20, directoryPath: ""),
            documents: [:], updatedAt: Date())
        snapshot.documents = snapshot.documents.filter { $0.value.displayPath != document.displayPath }
        snapshot.documents[document.id] = document
        snapshot.updatedAt = Date()
        try persist(snapshot, instanceId: instanceId, workspaceId: workspaceId)
    }

    func document(reference: String, instanceId: String, workspaceId: String) -> AidenWorkspaceFileDocument? {
        guard let path = AidenWorkspaceFileLink.path(reference) else { return nil }
        return load(instanceId: instanceId, workspaceId: workspaceId)?.documents.values.first { $0.displayPath == path }
    }

    private func persist(_ snapshot: Snapshot, instanceId: String, workspaceId: String) throws {
        let destination = file(instanceId: instanceId, workspaceId: workspaceId)
        let parent = destination.deletingLastPathComponent()
        try FileManager.default.createDirectory(
            at: parent,
            withIntermediateDirectories: true,
            attributes: [.protectionKey: FileProtectionType.completeUntilFirstUserAuthentication]
        )
        var protectedParent = parent
        var dirValues = URLResourceValues()
        dirValues.isExcludedFromBackup = true
        try? protectedParent.setResourceValues(dirValues)
        var value = snapshot
        var data = try JSONEncoder().encode(value)
        if data.count > maximumBytes {
            value.documents = [:]
            data = try JSONEncoder().encode(value)
        }
        guard data.count <= maximumBytes else { return }
        try data.write(to: destination, options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
        var protectedFile = destination
        var fileValues = URLResourceValues()
        fileValues.isExcludedFromBackup = true
        try? protectedFile.setResourceValues(fileValues)
        rememberInMemory(value, byteCount: data.count, key: CacheKey(instanceId: instanceId, workspaceId: workspaceId))
    }

    private func touchMemoryEntry(_ key: CacheKey) {
        if let existingIndex = memoryAccessOrder.firstIndex(of: key) {
            memoryAccessOrder.remove(at: existingIndex)
        }
        memoryAccessOrder.append(key)
    }

    private func rememberInMemory(_ snapshot: Snapshot, byteCount: Int, key: CacheKey) {
        if let previous = memorySnapshots.removeValue(forKey: key) {
            memoryTotalBytes = max(0, memoryTotalBytes - previous.byteCount)
        }
        guard byteCount <= Self.maxMemoryBytes else {
            memoryAccessOrder.removeAll { $0 == key }
            return
        }
        memorySnapshots[key] = (snapshot, byteCount)
        memoryTotalBytes += byteCount
        touchMemoryEntry(key)
        while memoryAccessOrder.count > Self.maxMemoryEntries || memoryTotalBytes > Self.maxMemoryBytes {
            let evicted = memoryAccessOrder.removeFirst()
            if let removed = memorySnapshots.removeValue(forKey: evicted) {
                memoryTotalBytes = max(0, memoryTotalBytes - removed.byteCount)
            }
        }
    }

    private func invalidateMemoryEntry(_ key: CacheKey) {
        if let removed = memorySnapshots.removeValue(forKey: key) {
            memoryTotalBytes = max(0, memoryTotalBytes - removed.byteCount)
        }
        memoryAccessOrder.removeAll { $0 == key }
    }

    private func file(instanceId: String, workspaceId: String) -> URL {
        let digest = SHA256.hash(data: Data(workspaceId.utf8))
            .map { String(format: "%02x", $0) }
            .joined()
        return directory
            .appending(path: instanceDigest(instanceId), directoryHint: .isDirectory)
            .appending(path: "\(digest).json")
    }

    private func instanceDigest(_ instanceId: String) -> String {
        SHA256.hash(data: Data(instanceId.utf8))
            .map { String(format: "%02x", $0) }
            .joined()
    }

    private func legacyFile(instanceId: String, workspaceId: String) -> URL {
        let digest = SHA256.hash(data: Data("\(instanceId)\u{0}\(workspaceId)".utf8))
            .map { String(format: "%02x", $0) }
            .joined()
        return directory.appending(path: "\(digest).json")
    }
}

@MainActor
@Observable
final class AidenWorkspaceFilesModel {
    static let staleFolderRecoveryMessage = "Files refreshed because that folder link is no longer current. Reopen the folder to continue."
    static let staleFileRecoveryMessage = "Files refreshed because that file link is no longer current. Reopen the file to continue."

    static func isStaleHandleError(_ error: Error) -> Bool {
        guard case let AidenRemoteClientError.server(_, body) = error else { return false }
        return body.code.rawValue == "handle_invalid" || body.code.rawValue == "handle_expired"
    }

    var index: AidenWorkspaceFileIndex?
    var document: AidenWorkspaceFileDocument?
    var draft = ""
    var expanded: Set<String> = []
    var cursors: [String: String] = [:]
    var loadingFolders: Set<String> = []
    var loadedFolders: Set<String> = []
    private var revision = UUID()
    private var openRevision = UUID()
    var isLoading = false
    var isSaving = false
    var isOfflineIndex = false
    var isOfflineDocument = false
    var canLoadPage: Bool { !isOfflineIndex }
    var canEditDocument: Bool { !isOfflineDocument }
    var errorMessage: String?

    private let workspace: AidenWorkspace
    /// The machine whose files these are.
    private let owner: AidenRemoteRequestContext
    private let cache: AidenWorkspaceEnvironmentCache
    private let hapticScope = UUID()

    init(
        workspace: AidenWorkspace,
        owner: AidenRemoteRequestContext,
        cache: AidenWorkspaceEnvironmentCache = .shared
    ) {
        self.workspace = workspace
        self.owner = owner
        self.cache = cache
    }

    private func context(on coordinator: AidenRemoteCoordinator) -> AidenRemoteRequestContext? { owner }

    private func stillHolds(_ context: AidenRemoteRequestContext, _ coordinator: AidenRemoteCoordinator) -> Bool {
        coordinator.holds(context)
    }

    func isConnected(_ coordinator: AidenRemoteCoordinator) -> Bool {
        coordinator.hosts.connection(for: owner.instanceId)?.connectionState == .connected
    }

    func setHapticsActive(_ active: Bool, coordinator: AidenRemoteCoordinator) {
        if active {
            coordinator.haptics.activate(scope: hapticScope)
        } else {
            coordinator.haptics.deactivate(scope: hapticScope)
        }
    }

    private enum IndexLoadEvent: Sendable {
        case cache(AidenWorkspaceEnvironmentCache.Snapshot?)
        case live(Result<AidenWorkspaceFileIndex, Error>)
    }

    private enum DocumentOpenEvent: Sendable {
        case cache(AidenWorkspaceFileDocument?)
        case live(Result<AidenWorkspaceFileDocument, Error>)
    }

    private nonisolated static func fetchLiveIndex(
        client: AidenRemoteClient,
        workspaceId: String
    ) async -> Result<AidenWorkspaceFileIndex, Error> {
        do {
            do {
                return .success(try await client.workspaceFilePage(workspaceId: workspaceId))
            } catch AidenRemoteClientError.server(let status, _) where status == 400 || status == 404 {
                return .success(try await client.workspaceFiles(workspaceId: workspaceId))
            }
        } catch {
            return .failure(error)
        }
    }

    func load(coordinator: AidenRemoteCoordinator) async {
        guard !isLoading, let context = context(on: coordinator) else { return }
        let instanceId = context.instanceId
        let workspaceId = workspace.id
        isLoading = true
        revision = UUID()
        let requestRevision = revision
        errorMessage = nil
        defer { if revision == requestRevision { isLoading = false } }
        // Cache-first SWR: start live fetch and cache hydration concurrently so
        // disk decode never delays network, a late cache read never overwrites a
        // faster live response, and a cache miss never reads disk twice.
        if isConnected(coordinator) {
            do {
                let client = try coordinator.remoteClient(for: context)
                let cache = self.cache
                let shouldHydrateCache = index == nil
                var liveIndex: AidenWorkspaceFileIndex?
                var liveFailure: Error?
                var didCancel = false
                await withTaskGroup(of: IndexLoadEvent.self) { group in
                    group.addTask {
                        .live(await Self.fetchLiveIndex(client: client, workspaceId: workspaceId))
                    }
                    if shouldHydrateCache {
                        group.addTask {
                            .cache(await cache.load(instanceId: instanceId, workspaceId: workspaceId))
                        }
                    }
                    for await event in group {
                        switch event {
                        case .cache(let cached):
                            guard liveIndex == nil,
                                  !didCancel,
                                  index == nil,
                                  let cached,
                                  stillHolds(context, coordinator),
                                  revision == requestRevision else { continue }
                            index = cached.index
                            isOfflineIndex = liveFailure != nil || !isConnected(coordinator)
                        case .live(.success(let value)):
                            liveIndex = value
                            group.cancelAll()
                            guard stillHolds(context, coordinator), revision == requestRevision else { continue }
                            index = value
                            expanded = []
                            cursors = value.nextCursor.map { ["": $0] } ?? [:]
                            loadedFolders = [""]
                            loadingFolders = []
                            isOfflineIndex = false
                        case .live(.failure(let error)):
                            if aidenIsCancellation(error) {
                                didCancel = true
                                group.cancelAll()
                                continue
                            }
                            liveFailure = error
                        }
                    }
                }
                if didCancel { return }
                guard stillHolds(context, coordinator), revision == requestRevision else { return }
                if let liveIndex {
                    try? await cache.store(index: liveIndex, instanceId: instanceId, workspaceId: workspaceId)
                    return
                }
                if let liveFailure {
                    errorMessage = liveFailure.localizedDescription
                    if index != nil {
                        isOfflineIndex = true
                    }
                    return
                }
            } catch let error where aidenIsCancellation(error) {
                return
            } catch {
                guard stillHolds(context, coordinator), revision == requestRevision else { return }
                errorMessage = error.localizedDescription
            }
        }
        if index != nil {
            isOfflineIndex = true
        } else if let cached = await cache.load(instanceId: instanceId, workspaceId: workspaceId) {
            guard stillHolds(context, coordinator), revision == requestRevision else { return }
            index = cached.index
            isOfflineIndex = true
        } else if stillHolds(context, coordinator), revision == requestRevision, errorMessage == nil {
            errorMessage = "Connect to Aiden Agent to load workspace files."
        }
    }

    private func recoverFromStaleHandle(
        message: String,
        openFence: UUID? = nil,
        coordinator: AidenRemoteCoordinator
    ) async {
        guard let context = context(on: coordinator), stillHolds(context, coordinator) else { return }
        let instanceId = context.instanceId
        index = nil
        expanded = []
        cursors = [:]
        loadedFolders = []
        loadingFolders = []
        if openFence == nil || openFence == openRevision {
            errorMessage = message
        }
        guard !isLoading else { return }
        isLoading = true
        revision = UUID()
        let recoveryRevision = revision
        defer { if revision == recoveryRevision { isLoading = false } }
        if isConnected(coordinator) {
            do {
                let value: AidenWorkspaceFileIndex
                do {
                    value = try await coordinator.remoteClient(for: context).workspaceFilePage(workspaceId: workspace.id)
                } catch AidenRemoteClientError.server(let status, _) where status == 400 || status == 404 {
                    value = try await coordinator.remoteClient(for: context).workspaceFiles(workspaceId: workspace.id)
                }
                guard stillHolds(context, coordinator), revision == recoveryRevision else { return }
                index = value
                expanded = []
                cursors = value.nextCursor.map { ["": $0] } ?? [:]
                loadedFolders = [""]
                loadingFolders = []
                isOfflineIndex = false
                if openFence == nil || openFence == openRevision {
                    errorMessage = message
                }
                try? await cache.store(index: value, instanceId: instanceId, workspaceId: workspace.id)
                return
            } catch let error where aidenIsCancellation(error) {
                return
            } catch {
                guard stillHolds(context, coordinator), revision == recoveryRevision else { return }
                if openFence == nil || openFence == openRevision {
                    errorMessage = error.localizedDescription
                }
            }
        }
        if let cached = await cache.load(instanceId: instanceId, workspaceId: workspace.id) {
            guard stillHolds(context, coordinator), revision == recoveryRevision else { return }
            index = cached.index
            isOfflineIndex = true
        }
    }

    func toggle(_ entry: AidenWorkspaceFileEntry, coordinator: AidenRemoteCoordinator) async {
        let path = entry.displayPath
        if expanded.contains(path) { expanded.remove(path); return }
        expanded.insert(path)
        if !loadedFolders.contains(path), index?.directoryPath != nil, canLoadPage {
            await loadPage(directory: entry, coordinator: coordinator)
        }
    }

    func loadPage(directory: AidenWorkspaceFileEntry?, coordinator: AidenRemoteCoordinator) async {
        let path = directory?.displayPath ?? ""
        guard !isLoading, !loadingFolders.contains(path), canLoadPage,
              let context = context(on: coordinator), isConnected(coordinator) else { return }
        let requestRevision = revision
        loadingFolders.insert(path)
        defer { if revision == requestRevision { loadingFolders.remove(path) } }
        do {
            let page = try await coordinator.remoteClient(for: context).workspaceFilePage(
                workspaceId: workspace.id, directoryId: directory?.id, cursor: cursors[path]
            )
            guard stillHolds(context, coordinator), revision == requestRevision, let previous = index else { return }
            let existingPaths = Set(previous.entries.map(\.displayPath))
            let additions = page.entries.filter { !existingPaths.contains($0.displayPath) }
            guard previous.entries.count + additions.count <= 4_000 else {
                errorMessage = "The loaded tree reached 4,000 entries. Refresh Files to browse another folder."
                return
            }
            index = AidenWorkspaceFileIndex(snapshotId: previous.snapshotId, entries: previous.entries + additions,
                truncated: previous.truncated || page.truncated, maxEntries: 4_000, maxDepth: 20, directoryPath: "")
            cursors[path] = page.nextCursor
            loadedFolders.insert(path)
            if let index { try? await cache.store(index: index, instanceId: context.instanceId, workspaceId: workspace.id) }
        } catch {
            guard stillHolds(context, coordinator), revision == requestRevision, !aidenIsCancellation(error) else { return }
            expanded.remove(path)
            if Self.isStaleHandleError(error) {
                loadingFolders.remove(path)
                await recoverFromStaleHandle(message: Self.staleFolderRecoveryMessage, coordinator: coordinator)
                return
            }
            errorMessage = error.localizedDescription
        }
    }

    func openLink(_ reference: String, coordinator: AidenRemoteCoordinator) async -> Bool {
        guard let context = context(on: coordinator) else { return false }
        openRevision = UUID()
        let requestRevision = openRevision
        do {
            let value = try await coordinator.remoteClient(for: context).workspaceLinkedFile(workspaceId: workspace.id, reference: reference)
            guard stillHolds(context, coordinator), openRevision == requestRevision else { return false }
            document = value
            draft = value.content
            isOfflineDocument = false
            try? await cache.store(document: value, instanceId: context.instanceId, workspaceId: workspace.id)
            return true
        } catch {
            guard stillHolds(context, coordinator), openRevision == requestRevision, !aidenIsCancellation(error) else { return false }
            if let value = await cache.document(reference: reference, instanceId: context.instanceId, workspaceId: workspace.id) {
                guard stillHolds(context, coordinator), openRevision == requestRevision else { return false }
                document = value
                draft = value.content
                isOfflineDocument = true
                return true
            }
            errorMessage = "This workspace file could not be opened. Browse Files to locate it."
            return false
        }
    }

    @discardableResult
    func open(_ entry: AidenWorkspaceFileEntry, coordinator: AidenRemoteCoordinator) async -> Bool {
        guard entry.kind == .file, let context = context(on: coordinator) else { return false }
        let instanceId = context.instanceId
        let workspaceId = workspace.id
        openRevision = UUID()
        let requestRevision = openRevision
        errorMessage = nil
        // Cache-first SWR: start live fetch and cache hydration concurrently so
        // disk decode never delays network. Cached docs stay read-only until the
        // live version lands, and a late cache read cannot overwrite a live doc.
        if isConnected(coordinator) {
            do {
                let client = try coordinator.remoteClient(for: context)
                let cache = self.cache
                let entryId = entry.id
                let entryPath = entry.displayPath
                var liveValue: AidenWorkspaceFileDocument?
                var liveFailure: Error?
                var didCancel = false
                var hydratedCached = false
                await withTaskGroup(of: DocumentOpenEvent.self) { group in
                    group.addTask {
                        do {
                            let value = try await client.workspaceFile(
                                workspaceId: workspaceId,
                                fileId: entryId
                            )
                            return .live(.success(value))
                        } catch {
                            return .live(.failure(error))
                        }
                    }
                    group.addTask {
                        let cached = await cache.load(instanceId: instanceId, workspaceId: workspaceId)
                        let match = cached?.documents[entryId]
                            ?? cached?.documents.values.first(where: { $0.displayPath == entryPath })
                        return .cache(match)
                    }
                    for await event in group {
                        switch event {
                        case .cache(let value):
                            guard liveValue == nil,
                                  !didCancel,
                                  let value,
                                  stillHolds(context, coordinator),
                                  openRevision == requestRevision else { continue }
                            if let liveFailure, Self.isStaleHandleError(liveFailure) { continue }
                            document = value
                            draft = value.content
                            isOfflineDocument = true
                            hydratedCached = true
                        case .live(.success(let value)):
                            liveValue = value
                            group.cancelAll()
                            guard stillHolds(context, coordinator), openRevision == requestRevision else { continue }
                            document = value
                            draft = value.content
                            isOfflineDocument = false
                        case .live(.failure(let error)):
                            if aidenIsCancellation(error) {
                                didCancel = true
                                group.cancelAll()
                                continue
                            }
                            liveFailure = error
                            if Self.isStaleHandleError(error) {
                                group.cancelAll()
                            }
                        }
                    }
                }
                if didCancel { return false }
                guard stillHolds(context, coordinator), openRevision == requestRevision else { return false }
                if let liveValue {
                    try? await cache.store(document: liveValue, instanceId: instanceId, workspaceId: workspaceId)
                    return true
                }
                if let liveFailure {
                    if Self.isStaleHandleError(liveFailure) {
                        await recoverFromStaleHandle(
                            message: Self.staleFileRecoveryMessage,
                            openFence: requestRevision,
                            coordinator: coordinator
                        )
                        return false
                    }
                    errorMessage = liveFailure.localizedDescription
                }
                return hydratedCached
            } catch let error where aidenIsCancellation(error) {
                return false
            } catch {
                guard stillHolds(context, coordinator), openRevision == requestRevision else { return false }
                errorMessage = error.localizedDescription
            }
        }
        if let cached = await cache.load(instanceId: instanceId, workspaceId: workspaceId),
           let value = cached.documents[entry.id] ?? cached.documents.values.first(where: { $0.displayPath == entry.displayPath }) {
            guard stillHolds(context, coordinator), openRevision == requestRevision else { return false }
            document = value
            draft = value.content
            isOfflineDocument = true
            return true
        }
        return false
    }

    func save(coordinator: AidenRemoteCoordinator) async -> Bool {
        guard isConnected(coordinator),
              canEditDocument,
              !isSaving,
              let document,
              let context = context(on: coordinator) else { return false }
        let instanceId = context.instanceId
        isSaving = true
        errorMessage = nil
        defer { isSaving = false }
        do {
            let saved = try await coordinator.remoteClient(for: context).writeWorkspaceFile(
                workspaceId: workspace.id,
                fileId: document.id,
                displayPath: document.displayPath,
                content: draft,
                expectedVersion: document.version
            )
            guard stillHolds(context, coordinator) else { return false }
            self.document = saved
            draft = saved.content
            // Lazy saves rotate the file handle; keep the tree bound to it.
            if let current = index {
                let rebound = current.rebinding(fileID: document.id, to: saved.id)
                if rebound != current {
                    index = rebound
                    try? await cache.store(index: rebound, instanceId: instanceId, workspaceId: workspace.id)
                }
            }
            try? await cache.store(document: saved, instanceId: instanceId, workspaceId: workspace.id)
            coordinator.haptics.play(
                .success,
                scope: hapticScope,
                dedupeKey: "file-save:\(workspace.id):\(saved.id):\(saved.version)"
            )
            return true
        } catch let error where aidenIsCancellation(error) {
            return false
        } catch {
            guard stillHolds(context, coordinator) else { return false }
            if case AidenRemoteClientError.server(_, let body) = error,
               body.code.rawValue == "revision_conflict" {
                errorMessage = "This file changed on the paired computer. Reload it before saving again."
                coordinator.haptics.play(.warning, scope: hapticScope)
            } else {
                errorMessage = error.localizedDescription
                coordinator.haptics.play(.error, scope: hapticScope)
            }
            return false
        }
    }

    func reloadDocument(coordinator: AidenRemoteCoordinator) async {
        guard let document else { return }
        let entry = index?.entries.first(where: { $0.id == document.id }) ?? AidenWorkspaceFileEntry(
            id: document.id,
            displayPath: document.displayPath,
            name: (document.displayPath as NSString).lastPathComponent,
            kind: .file,
            size: nil,
            language: nil
        )
        _ = await open(entry, coordinator: coordinator)
    }
}

struct AidenWorkspaceFilesView: View {
    @Bindable var coordinator: AidenRemoteCoordinator
    let workspace: AidenWorkspace
    @State private var model: AidenWorkspaceFilesModel
    @State private var search = ""
    @State private var isShowingDocument = false
    let initialReference: String?

    init(
        coordinator: AidenRemoteCoordinator,
        workspace: AidenWorkspace,
        owner: AidenRemoteRequestContext,
        initialReference: String? = nil
    ) {
        self.initialReference = initialReference
        self.coordinator = coordinator
        self.workspace = workspace
        _model = State(initialValue: AidenWorkspaceFilesModel(workspace: workspace, owner: owner))
    }

    private var entries: [AidenWorkspaceFileEntry] {
        AidenWorkspaceFileTree.visible(model.index?.entries ?? [], expanded: model.expanded, search: search)
    }

    var body: some View {
        List {
            if model.isOfflineIndex {
                Section {
                    Label("Showing the last downloaded snapshot. Editing is disabled.", systemImage: "wifi.slash")
                        .foregroundStyle(.secondary)
                }
            }
            if let index = model.index, index.truncated {
                Section {
                    Label("This bounded index contains up to 4,000 entries and may be incomplete.", systemImage: "exclamationmark.triangle")
                }
            }
            Section("Files") {
                ForEach(entries) { entry in
                    Button {
                        Task {
                            if entry.kind == .directory {
                                await model.toggle(entry, coordinator: coordinator)
                            } else if await model.open(entry, coordinator: coordinator) {
                                isShowingDocument = true
                            }
                        }
                    } label: {
                        Label {
                            VStack(alignment: .leading, spacing: 2) {
                                Text(entry.name)
                                    .foregroundStyle(.primary)
                                Text(entry.displayPath)
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                                    .lineLimit(1)
                            }
                        } icon: {
                            Image(systemName: entry.kind == .directory ? (model.expanded.contains(entry.displayPath) ? "folder.fill" : "folder") : entry.kind == .symlink ? "link" : "doc.text")
                        }
                    }
                    .padding(.leading, CGFloat(min(12, entry.displayPath.split(separator: "/").count - 1)) * 12)
                    .disabled(entry.kind == .symlink || model.loadingFolders.contains(entry.displayPath))
                    .accessibilityValue(entry.kind == .directory ? (model.expanded.contains(entry.displayPath) ? "Expanded" : "Collapsed") : "")
                    if model.expanded.contains(entry.displayPath), model.cursors[entry.displayPath] != nil {
                        Button("Load more in \(entry.name)") { Task { await model.loadPage(directory: entry, coordinator: coordinator) } }
                            .disabled(model.loadingFolders.contains(entry.displayPath))
                    }
                }
                if model.cursors[""] != nil {
                    Button("Load more files") { Task { await model.loadPage(directory: nil, coordinator: coordinator) } }
                        .disabled(model.loadingFolders.contains(""))
                }
            }
        }
        .overlay {
            if model.isLoading && model.index == nil { ProgressView("Loading files…") }
        }
        .navigationTitle("Files")
        .searchable(text: $search, prompt: "Search loaded files")
        .refreshable { await model.load(coordinator: coordinator) }
        .task {
            await model.load(coordinator: coordinator)
            if let initialReference {
                if await model.openLink(initialReference, coordinator: coordinator) { isShowingDocument = true }
            }
        }
        .onAppear { model.setHapticsActive(true, coordinator: coordinator) }
        .onDisappear { model.setHapticsActive(false, coordinator: coordinator) }
        .sheet(isPresented: $isShowingDocument) {
            AidenWorkspaceFileEditorView(coordinator: coordinator, model: model)
        }
        .alert("Files", isPresented: Binding(
            get: { model.errorMessage != nil && !isShowingDocument },
            set: { if !$0 { model.errorMessage = nil } }
        )) {
            Button("OK", role: .cancel) { model.errorMessage = nil }
        } message: {
            Text(model.errorMessage ?? "The file operation failed.")
        }
    }
}

/// One workspace file. An `.html`/`.htm` file opens on Preview (a sandboxed,
/// themed page of the draft, so unsaved edits show) with a Source toggle.
private struct AidenWorkspaceFileEditorView: View {
    @Environment(\.dismiss) private var dismiss
    @Environment(\.aidenPalette) private var palette
    @Bindable var coordinator: AidenRemoteCoordinator
    @Bindable var model: AidenWorkspaceFilesModel
    @State private var isConfirmingDiscard = false
    @State private var isEditing = false
    @State private var mode: AidenWorkspaceHTMLPreview.Mode

    init(coordinator: AidenRemoteCoordinator, model: AidenWorkspaceFilesModel) {
        self.coordinator = coordinator
        self.model = model
        _mode = State(initialValue: model.document.map(AidenWorkspaceHTMLPreview.initialMode(for:)) ?? .source)
    }

    private var isDirty: Bool { model.document.map { $0.content != model.draft } ?? false }
    private var isHTML: Bool { model.document.map { AidenWorkspaceHTMLPreview.isHTML($0.displayPath) } ?? false }
    private var canPreview: Bool { model.document.map(AidenWorkspaceHTMLPreview.canPreview) ?? false }
    private var showsPreview: Bool { canPreview && mode == .preview }

    var body: some View {
        NavigationStack {
            Group {
                if showsPreview {
                    AidenWorkspaceHTMLPreviewPane(html: model.draft)
                } else if isEditing {
                    TextEditor(text: $model.draft)
                        .disabled(!model.canEditDocument || !model.isConnected(coordinator))
                        .scrollContentBackground(.hidden)
                        .font(.system(.body, design: .monospaced))
                        .padding(.horizontal, 8)
                } else {
                    ScrollView([.vertical, .horizontal]) {
                        LazyVStack(alignment: .leading, spacing: 4) {
                            ForEach(Array(AidenWorkspaceSourcePreview.lines(model.draft).enumerated()), id: \.offset) { line in
                                HStack(alignment: .top, spacing: 12) {
                                    Text(String(line.offset + 1)).foregroundStyle(.secondary).frame(minWidth: 40, alignment: .trailing)
                                    Text(line.element).textSelection(.enabled)
                                }
                            }
                        }.padding()
                    }
                    // Short files start at the top, where the page did.
                    .defaultScrollAnchor(.topLeading)
                    .font(.system(.body, design: .monospaced))
                    .padding(.horizontal, 8)
                }
            }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .background(palette.canvas.ignoresSafeArea())
                .navigationTitle(model.document?.displayPath ?? "File")
                // The Preview/Source switch takes the title's place, and a
                // workspace often has several `index.html` files.
                .navigationSubtitle(isHTML ? (model.document?.displayPath ?? "") : "")
                .navigationBarTitleDisplayMode(.inline)
                .safeAreaInset(edge: .top, spacing: 0) {
                    if isHTML && !canPreview {
                        Text("This file is too large to preview.")
                            .font(.footnote)
                            .foregroundStyle(palette.secondary)
                            .frame(maxWidth: .infinity)
                            .padding(.horizontal, 16)
                            .padding(.vertical, 8)
                    }
                }
                .safeAreaInset(edge: .bottom) {
                    if let message = model.errorMessage {
                        VStack(spacing: 8) {
                            Text(message).font(.footnote).foregroundStyle(.secondary)
                            if message.contains("changed on the paired computer") {
                                Button("Reload from computer") {
                                    Task { await model.reloadDocument(coordinator: coordinator) }
                                }
                            }
                        }
                        .padding()
                        .frame(maxWidth: .infinity)
                        .background(.regularMaterial)
                    }
                }
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) {
                        Button("Done") {
                            if isDirty && model.canEditDocument {
                                isConfirmingDiscard = true
                            } else {
                                dismiss()
                            }
                        }
                    }
                    if isHTML {
                        ToolbarItem(placement: .principal) {
                            Picker("View", selection: modeSelection) {
                                Text("Preview").tag(AidenWorkspaceHTMLPreview.Mode.preview)
                                Text("Source").tag(AidenWorkspaceHTMLPreview.Mode.source)
                            }
                            .pickerStyle(.segmented)
                            .fixedSize()
                            .disabled(!canPreview)
                        }
                    }
                    ToolbarItem(placement: .confirmationAction) {
                        if !isEditing {
                            Button("Edit") {
                                mode = .source
                                isEditing = true
                            }
                                .disabled(!model.canEditDocument || !model.isConnected(coordinator))
                        } else {
                        Button("Save") { Task { _ = await model.save(coordinator: coordinator) } }
                            .disabled(
                                !isDirty || model.isSaving || !model.canEditDocument ||
                                !model.isConnected(coordinator) || model.document?.truncated == true
                            )
                        }
                    }
                }
        }
        .interactiveDismissDisabled(isDirty && model.canEditDocument)
        .confirmationDialog("Discard unsaved changes?", isPresented: $isConfirmingDiscard) {
            Button("Discard Changes", role: .destructive) { dismiss() }
            Button("Keep Editing", role: .cancel) {}
        }
        .onChange(of: model.document?.id) {
            isEditing = false
            mode = model.document.map(AidenWorkspaceHTMLPreview.initialMode(for:)) ?? .source
        }
    }

    /// Edit shows Source. Preview while editing shows the draft as a page and
    /// keeps editing on, so Save stays one tap away.
    private var modeSelection: Binding<AidenWorkspaceHTMLPreview.Mode> {
        Binding(
            get: { canPreview ? mode : .source },
            set: { mode = $0 }
        )
    }
}

#if DEBUG
/// The editor for the DEBUG workspace fixture; the editor itself stays private.
struct AidenWorkspaceFileEditorFixtureHost: View {
    let coordinator: AidenRemoteCoordinator
    let model: AidenWorkspaceFilesModel

    var body: some View {
        AidenWorkspaceFileEditorView(coordinator: coordinator, model: model)
    }
}
#endif

/// A workspace page in the sandboxed preview: scripts on, no network, Aiden's
/// theme underneath the page's own styles. It has no base URL, so relative
/// resources (`style.css`, `img/a.png`) don't load.
private struct AidenWorkspaceHTMLPreviewPane: View {
    let html: String

    @Environment(AidenAppearanceStore.self) private var appearance
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenCodeTypography) private var codeTypography
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @Environment(\.openURL) private var openURL
    @State private var pendingLink: URL?
    @State private var failed = false
    @State private var reloadKey = 0

    /// The sandboxed view loads once, so a new theme, draft or Retry gets a
    /// new view.
    private struct LoadKey: Hashable {
        let themeCSS: String
        let htmlHash: Int
        let reload: Int
    }

    private var themeCSS: String {
        AidenHTMLPreviewTheme.css(
            palette: palette,
            colorScheme: colorScheme,
            uiFont: appearance.uiFont(for: colorScheme),
            codeFont: codeTypography.font,
            bodySize: AidenMarkdownMetrics.bodySize(for: dynamicTypeSize)
        )
    }

    var body: some View {
        content
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(palette.canvas.ignoresSafeArea())
            .alert(
                "Open link?",
                isPresented: Binding(
                    get: { pendingLink != nil },
                    set: { if !$0 { pendingLink = nil } }
                ),
                presenting: pendingLink
            ) { link in
                Button("Open") {
                    pendingLink = nil
                    openURL(link)
                }
                Button("Cancel", role: .cancel) { pendingLink = nil }
            } message: { link in
                Text(link.host() ?? link.absoluteString)
            }
    }

    @ViewBuilder
    private var content: some View {
        if failed {
            VStack(spacing: 14) {
                Image(systemName: "exclamationmark.triangle")
                    .font(.title2)
                    .foregroundStyle(palette.warning)
                    .accessibilityHidden(true)
                Text("Couldn't display this page.")
                    .font(.callout)
                    .foregroundStyle(palette.foreground)
                    .multilineTextAlignment(.center)
                Button("Retry") {
                    failed = false
                    reloadKey += 1
                }
                .frame(minHeight: 44)
            }
            .padding(24)
        } else {
            let css = themeCSS
            AidenSandboxedHTMLView(
                html: html,
                allowsScripts: true,
                themeCSS: css,
                scrolls: true,
                onLinkOffer: { pendingLink = $0 },
                onFailure: { failed = true }
            )
            .id(LoadKey(themeCSS: css, htmlHash: html.hashValue, reload: reloadKey))
        }
    }
}

private enum AidenPendingGitMutation {
    case commit(UUID, snapshot: String, message: String, stagedOnly: Bool)
    case checkout(UUID, snapshot: String, branch: String)
    case createBranch(UUID, name: String, startPoint: String)
    case push(UUID, snapshot: String, remote: String, branch: String)
    case createWorktree(UUID, branch: String, name: String)

    var idempotencyKey: UUID {
        switch self {
        case .commit(let key, _, _, _), .checkout(let key, _, _),
             .createBranch(let key, _, _), .push(let key, _, _, _),
             .createWorktree(let key, _, _): key
        }
    }
}

@MainActor
@Observable
final class AidenWorkspaceGitModel {
    var review: AidenGitReview?
    var reviewSnapshotId: String?
    var commitCapability: AidenGitCapability?
    var branches: AidenGitBranches?
    var branchesSnapshotId: String?
    var comparison: AidenGitComparison?
    var selectedDiff: AidenGitDiff?
    var pushCapability: AidenGitPushCapability?
    var pushSnapshotId: String?
    var isLoading = false
    var errorMessage: String?
    /// Why the last read of the review failed, kept after its alert is
    /// dismissed so a review that never arrived never reads as a clean tree.
    /// Nil while a read is under way and once one succeeds.
    var loadFailure: String?
    var lastMessage: String?
    /// Bumped by every diff request and by `dismissDiff`, so only the newest
    /// request's answer is shown and none arrives after its sheet closed.
    private var diffGeneration = 0
    private var pendingMutation: AidenPendingGitMutation?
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

    var canRetryPendingMutation: Bool { pendingMutation != nil }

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

    /// Reads Git on the target's machine, hydrating the cached summary first so
    /// the branch and changed files appear immediately without a skeleton flash.
    /// Cached summaries leave `reviewSnapshotId` and `commitCapability` nil so
    /// Git writes always wait on a fresh live review.
    func refresh(on target: AidenWorkspaceGitTarget, workspaceId: String) async {
        let snapshotCache = target.coordinator.readSnapshotCache
        let instanceId = target.context.instanceId
        let deviceId = target.context.deviceId
        let requestFence = snapshotCache.currentFence(for: instanceId)
        var hydratedFromDisk = false
        if review == nil,
           let cached = await snapshotCache.load(
               CachedGitSummary.self,
               key: AidenReadSnapshotKey.gitSummary(workspaceId: workspaceId),
               instanceId: instanceId,
               deviceId: deviceId
           ),
           target.holds(), review == nil {
            review = cached.payload.review
            if branches == nil { branches = cached.payload.branches }
            // Keep snapshot ID and commit capability unset until live review lands.
            reviewSnapshotId = nil
            commitCapability = nil
            hydratedFromDisk = true
        }
        guard target.isConnected else {
            let message = String(localized: "Connect to Aiden Agent to use Git.")
            errorMessage = message
            loadFailure = message
            return
        }
        guard let client = target.client() else { return }
        await refresh(client: client, workspaceId: workspaceId, isCurrent: target.holds)
        if target.holds(), let liveReview = review, reviewSnapshotId != nil {
            let summary = CachedGitSummary(review: liveReview, branches: branches)
            snapshotCache.enqueueSave(
                summary,
                key: AidenReadSnapshotKey.gitSummary(workspaceId: workspaceId),
                instanceId: instanceId,
                deviceId: deviceId,
                expectedFence: requestFence
            )
        } else if target.holds(), hydratedFromDisk, loadFailure != nil, reviewSnapshotId == nil {
            // Live review failed while connected (e.g. repo removed or refused):
            // clear the stale disk-hydrated summary rather than showing old files
            // alongside an error.
            review = nil
            branches = nil
            Task {
                await snapshotCache.remove(
                    key: AidenReadSnapshotKey.gitSummary(workspaceId: workspaceId),
                    instanceId: instanceId,
                    deviceId: deviceId
                )
            }
        }
    }

    func refresh(
        client: AidenRemoteClient,
        workspaceId: String,
        isCurrent: @MainActor () -> Bool
    ) async {
        guard !isLoading else { return }
        isLoading = true
        errorMessage = nil
        loadFailure = nil
        defer { isLoading = false }
        async let reviewOutcome: Result<AidenGitResult, Error> = {
            do {
                return .success(try await client.gitReview(workspaceId: workspaceId))
            } catch {
                return .failure(error)
            }
        }()
        async let branchOutcome: Result<AidenGitResult, Error> = {
            do {
                return .success(try await client.gitBranches(workspaceId: workspaceId))
            } catch {
                return .failure(error)
            }
        }()
        let (reviewResult, branchResult) = await (reviewOutcome, branchOutcome)
        guard isCurrent() else { return }
        var failureMessage: String?
        switch reviewResult {
        case .success(let envelope):
            if case .review(let value) = envelope.result {
                review = value
                reviewSnapshotId = envelope.snapshotId
                commitCapability = envelope.capability
            }
        case .failure(let error):
            if aidenIsCancellation(error) { return }
            failureMessage = error.localizedDescription
            loadFailure = error.localizedDescription
        }
        switch branchResult {
        case .success(let envelope):
            if case .branches(let value) = envelope.result {
                branches = value
                branchesSnapshotId = envelope.snapshotId
            }
        case .failure(let error):
            if !aidenIsCancellation(error), failureMessage == nil {
                failureMessage = error.localizedDescription
            }
        }
        if let failureMessage {
            errorMessage = failureMessage
        }
    }

    func diff(
        client: AidenRemoteClient,
        workspaceId: String,
        file: AidenGitFile,
        comparisonMode: Bool = false,
        isCurrent: @MainActor () -> Bool
    ) async {
        diffGeneration += 1
        let generation = diffGeneration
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
            guard isCurrent(), generation == diffGeneration else { return }
            if case .diff(let value) = result.result { selectedDiff = value }
        } catch {
            guard isCurrent(), generation == diffGeneration else { return }
            errorMessage = error.localizedDescription
        }
    }

    /// Closes the shown diff and drops any diff still on its way.
    func dismissDiff() {
        diffGeneration += 1
        selectedDiff = nil
    }

    /// True once the computer has made the commit, whether or not the
    /// refresh after it worked.
    @discardableResult
    func commit(client: AidenRemoteClient, workspaceId: String, message: String, stagedOnly: Bool, isCurrent: @escaping @MainActor () -> Bool) async -> Bool {
        guard canCommitReviewedChanges else { return false }
        let operation = AidenPendingGitMutation.commit(
            UUID(),
            snapshot: reviewSnapshotId ?? "",
            message: message,
            stagedOnly: stagedOnly
        )
        guard await execute(operation, client: client, workspaceId: workspaceId, isCurrent: isCurrent) else { return false }
        await refresh(client: client, workspaceId: workspaceId, isCurrent: isCurrent)
        return true
    }

    func checkout(client: AidenRemoteClient, workspaceId: String, branch: String, isCurrent: @escaping @MainActor () -> Bool) async {
        let operation = AidenPendingGitMutation.checkout(
            UUID(),
            snapshot: branchesSnapshotId ?? "",
            branch: branch
        )
        if await execute(operation, client: client, workspaceId: workspaceId, isCurrent: isCurrent) {
            await refresh(client: client, workspaceId: workspaceId, isCurrent: isCurrent)
        }
    }

    func createBranch(client: AidenRemoteClient, workspaceId: String, name: String, isCurrent: @escaping @MainActor () -> Bool) async {
        let operation = AidenPendingGitMutation.createBranch(
            UUID(),
            name: name,
            startPoint: branches?.current ?? "HEAD"
        )
        if await execute(operation, client: client, workspaceId: workspaceId, isCurrent: isCurrent) {
            await refresh(client: client, workspaceId: workspaceId, isCurrent: isCurrent)
        }
    }

    func preparePush(client: AidenRemoteClient, workspaceId: String, isCurrent: @MainActor () -> Bool) async {
        do {
            let result = try await client.gitPushCapability(workspaceId: workspaceId)
            guard isCurrent() else { return }
            if case .pushCapability(let value) = result.result {
                pushCapability = value
                pushSnapshotId = result.snapshotId
                if !value.allowed {
                    errorMessage = value.reason ?? "Push is unavailable for this workspace state."
                    haptics.play(
                        .warning,
                        scope: hapticScope,
                        dedupeKey: "git-push-capability:\(result.snapshotId ?? workspaceId)"
                    )
                }
            }
        } catch let error where aidenIsCancellation(error) {
            return
        } catch {
            guard isCurrent() else { return }
            errorMessage = error.localizedDescription
            haptics.play(.error, scope: hapticScope)
        }
    }

    func push(client: AidenRemoteClient, workspaceId: String, isCurrent: @escaping @MainActor () -> Bool) async {
        guard let pushCapability, let remote = pushCapability.remote, let branch = pushCapability.branch else { return }
        _ = await execute(
            .push(UUID(), snapshot: pushSnapshotId ?? "", remote: remote, branch: branch),
            client: client,
            workspaceId: workspaceId,
            isCurrent: isCurrent
        )
    }

    func compare(client: AidenRemoteClient, workspaceId: String, baseRef: String, isCurrent: @MainActor () -> Bool) async {
        do {
            let result = try await client.compareGit(workspaceId: workspaceId, baseRef: baseRef)
            guard isCurrent() else { return }
            if case .comparison(let value) = result.result { comparison = value }
        } catch {
            guard isCurrent() else { return }
            errorMessage = error.localizedDescription
        }
    }

    func createWorktree(client: AidenRemoteClient, workspaceId: String, branch: String, name: String, isCurrent: @escaping @MainActor () -> Bool) async {
        if await execute(
            .createWorktree(UUID(), branch: branch, name: name),
            client: client,
            workspaceId: workspaceId,
            isCurrent: isCurrent
        ) {
            await refresh(client: client, workspaceId: workspaceId, isCurrent: isCurrent)
        }
    }

    func retryPendingMutation(client: AidenRemoteClient, workspaceId: String, isCurrent: @escaping @MainActor () -> Bool) async {
        guard let pendingMutation else { return }
        if await execute(pendingMutation, client: client, workspaceId: workspaceId, isCurrent: isCurrent) {
            await refresh(client: client, workspaceId: workspaceId, isCurrent: isCurrent)
        }
    }

    private func execute(
        _ operation: AidenPendingGitMutation,
        client: AidenRemoteClient,
        workspaceId: String,
        isCurrent: @MainActor () -> Bool
    ) async -> Bool {
        isLoading = true
        errorMessage = nil
        pendingMutation = operation
        defer { isLoading = false }
        do {
            let value: AidenGitResult
            switch operation {
            case .commit(let key, let snapshot, let message, let stagedOnly):
                value = try await client.commitGit(
                    workspaceId: workspaceId,
                    snapshotId: snapshot,
                    message: message,
                    stagedOnly: stagedOnly,
                    idempotencyKey: key
                )
            case .checkout(let key, let snapshot, let branch):
                value = try await client.checkoutGitBranch(
                    workspaceId: workspaceId,
                    branch: branch,
                    snapshotId: snapshot,
                    idempotencyKey: key
                )
            case .createBranch(let key, let name, let startPoint):
                value = try await client.createGitBranch(
                    workspaceId: workspaceId,
                    name: name,
                    startPoint: startPoint,
                    idempotencyKey: key
                )
            case .push(let key, let snapshot, let remote, let branch):
                value = try await client.pushGit(
                    workspaceId: workspaceId,
                    snapshotId: snapshot,
                    remote: remote,
                    branch: branch,
                    idempotencyKey: key
                )
            case .createWorktree(let key, let branch, let name):
                value = try await client.createGitWorktree(
                    workspaceId: workspaceId,
                    branch: branch,
                    name: name,
                    idempotencyKey: key
                )
            }
            guard isCurrent() else { return false }
            var event: AidenHapticEvent = .success
            if case .mutation(let mutation) = value.result {
                lastMessage = mutation.warning.map { "\(mutation.message) \($0)" } ?? mutation.message
                if mutation.warning != nil { event = .warning }
            }
            pendingMutation = nil
            haptics.play(
                event,
                scope: hapticScope,
                dedupeKey: "git:\(workspaceId):\(operation.idempotencyKey.uuidString)"
            )
            return true
        } catch let error where aidenIsCancellation(error) {
            return false
        } catch {
            guard isCurrent() else { return false }
            let retain = shouldRetainForReconciliation(error)
            if !retain { pendingMutation = nil }
            errorMessage = retain
                ? "\(error.localizedDescription) Reconnect, then use Retry Last Git Operation to reconcile safely."
                : error.localizedDescription
            haptics.play(retain ? .warning : .error, scope: hapticScope)
            return false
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
