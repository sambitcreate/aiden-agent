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
            path: aidenSHA256Hex(instanceId),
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
        directory
            .appending(path: aidenSHA256Hex(instanceId), directoryHint: .isDirectory)
            .appending(path: "\(aidenSHA256Hex(workspaceId)).json")
    }

    private func legacyFile(instanceId: String, workspaceId: String) -> URL {
        directory.appending(path: "\(aidenSHA256Hex("\(instanceId)\u{0}\(workspaceId)")).json")
    }
}
