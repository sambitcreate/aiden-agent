import CryptoKit
import Foundation
import os

/// One cached read snapshot hydrated from `AidenReadSnapshotCache`.
struct AidenReadSnapshot<Payload: Codable & Sendable>: Sendable {
    let payload: Payload
    let etag: String?
    let savedAt: Date
    let serverRevision: String?
}

extension AidenReadSnapshot: Equatable where Payload: Equatable {}

/// Canonical key namespaces stored in `AidenReadSnapshotCache`.
enum AidenReadSnapshotKey {
    static let modelCatalog = "models"
    static let routineFeed = "routine-feed"
    static let keepAwake = "keep-awake"
    static let usageBotSpend = "usage:by-bot"

    static func usage(range: String) -> String { "usage:\(range)" }
    static func botRoutines(botId: String) -> String { "bot:\(botId):routines" }
    static func botMemory(botId: String) -> String { "bot:\(botId):memory" }
    static func gitSummary(workspaceId: String) -> String { "git:\(workspaceId):summary" }
}

/// Shared, bounded, file-protected Stale-While-Revalidate disk cache for small
/// read projections (model catalog, routine digest, usage, Bot routines/memory,
/// and Git summary).
///
/// Every entry is isolated by `(instanceId, deviceId)`, written atomically with
/// `.completeFileProtectionUntilFirstUserAuthentication`, excluded from iCloud
/// backup, bounded per device by count (`64`) and total bytes (`8 MiB`), and
/// purged in `AidenRemoteCoordinator.purgeInstallationDataUnlocked`.
actor AidenReadSnapshotCache {
    static let shared = AidenReadSnapshotCache()
    static let currentSchemaVersion = 1
    static let defaultMaxEntriesPerDevice = 64
    static let defaultMaxEntryBytes = 2 * 1_048_576
    static let defaultMaxTotalBytesPerDevice = 8 * 1_048_576

    private struct Envelope<Payload: Codable>: Codable {
        let schemaVersion: Int
        let instanceId: String
        let deviceId: String
        let key: String
        let etag: String?
        let savedAt: Date
        let serverRevision: String?
        let payload: Payload
    }

    private struct CanonicalContent<Payload: Encodable>: Encodable {
        let schemaVersion: Int
        let instanceId: String
        let deviceId: String
        let key: String
        let etag: String?
        let serverRevision: String?
        let payload: Payload
    }

    private struct LockState: Sendable {
        var fences: [String: UInt64] = [:]
        var writeSequences: [String: UInt64] = [:]
    }

    private struct DedupKey: Hashable {
        let instanceId: String
        let deviceId: String
        let key: String
    }

    private struct SavedFingerprint: Equatable {
        let contentDigest: String
        let savedDay: Date
    }

    private static let hexDigits: [UInt8] = Array("0123456789abcdef".utf8)

    private let root: URL
    private let fileManager: FileManager
    private let maxEntriesPerDevice: Int
    private let maxEntryBytes: Int
    private let maxTotalBytesPerDevice: Int
    private let lock = OSAllocatedUnfairLock(initialState: LockState())
    private var lastSavedFingerprints: [DedupKey: SavedFingerprint] = [:]

    init(
        root: URL? = nil,
        fileManager: FileManager = .default,
        maxEntriesPerDevice: Int = AidenReadSnapshotCache.defaultMaxEntriesPerDevice,
        maxEntryBytes: Int = AidenReadSnapshotCache.defaultMaxEntryBytes,
        maxTotalBytesPerDevice: Int = AidenReadSnapshotCache.defaultMaxTotalBytesPerDevice
    ) {
        self.fileManager = fileManager
        self.maxEntriesPerDevice = max(1, maxEntriesPerDevice)
        self.maxEntryBytes = max(1, maxEntryBytes)
        self.maxTotalBytesPerDevice = max(1, maxTotalBytesPerDevice)
        if let root {
            self.root = root
        } else {
            let applicationSupport =
                fileManager.urls(
                    for: .applicationSupportDirectory,
                    in: .userDomainMask
                ).first ?? fileManager.temporaryDirectory
            self.root =
                applicationSupport
                .appending(path: "AidenOnTheGo", directoryHint: .isDirectory)
                .appending(path: "ReadSnapshots-v1", directoryHint: .isDirectory)
        }
    }

    nonisolated func currentFence(for instanceId: String) -> UInt64 {
        guard !instanceId.isEmpty else { return 0 }
        return lock.withLock { $0.fences[instanceId] ?? 0 }
    }

    nonisolated func invalidateFence(for instanceId: String) {
        guard !instanceId.isEmpty else { return }
        lock.withLock { $0.fences[instanceId, default: 0] &+= 1 }
    }

    nonisolated func enqueueSave<T: Codable & Sendable>(
        _ payload: T,
        key: String,
        instanceId: String,
        deviceId: String,
        etag: String? = nil,
        serverRevision: String? = nil,
        savedAt: Date = Date(),
        expectedFence: UInt64? = nil
    ) {
        guard !instanceId.isEmpty, !deviceId.isEmpty, !key.isEmpty,
            savedAt.timeIntervalSince1970.isFinite
        else { return }
        let scopeKey = Self.writeSequenceKey(instanceId: instanceId, deviceId: deviceId, key: key)
        let ticket: (fence: UInt64, sequence: UInt64)? = lock.withLock { state in
            let currentFence = state.fences[instanceId] ?? 0
            if let expectedFence, expectedFence != currentFence {
                return nil
            }
            let nextSequence = (state.writeSequences[scopeKey] ?? 0) &+ 1
            state.writeSequences[scopeKey] = nextSequence
            return (expectedFence ?? currentFence, nextSequence)
        }
        guard let ticket else { return }
        Task {
            _ = await self.saveIfCurrent(
                payload,
                key: key,
                instanceId: instanceId,
                deviceId: deviceId,
                etag: etag,
                serverRevision: serverRevision,
                savedAt: savedAt,
                expectedFence: ticket.fence,
                expectedSequence: ticket.sequence
            )
        }
    }

    func load<T: Codable & Sendable>(
        _ type: T.Type,
        key: String,
        instanceId: String,
        deviceId: String
    ) -> AidenReadSnapshot<T>? {
        guard !instanceId.isEmpty, !deviceId.isEmpty, !key.isEmpty else { return nil }
        let url = entryURL(instanceId: instanceId, deviceId: deviceId, key: key)
        guard fileManager.fileExists(atPath: url.path) else { return nil }
        guard let attributes = try? fileManager.attributesOfItem(atPath: url.path),
            let size = attributes[.size] as? NSNumber,
            size.intValue <= maxEntryBytes,
            let data = try? Data(contentsOf: url, options: [.mappedIfSafe]),
            data.count <= maxEntryBytes,
            let envelope = try? JSONDecoder.aidenRemote().decode(Envelope<T>.self, from: data),
            envelope.schemaVersion == Self.currentSchemaVersion,
            envelope.instanceId == instanceId,
            envelope.deviceId == deviceId,
            envelope.key == key,
            envelope.savedAt.timeIntervalSince1970.isFinite
        else {
            // Corrupt, oversized, mismatched, or unknown-version files are
            // removed silently so cold launch falls back cleanly to live fetch.
            try? fileManager.removeItem(at: url)
            lastSavedFingerprints[DedupKey(instanceId: instanceId, deviceId: deviceId, key: key)] = nil
            return nil
        }
        return AidenReadSnapshot(
            payload: envelope.payload,
            etag: envelope.etag,
            savedAt: envelope.savedAt,
            serverRevision: envelope.serverRevision
        )
    }

    @discardableResult
    func save<T: Codable & Sendable>(
        _ payload: T,
        key: String,
        instanceId: String,
        deviceId: String,
        etag: String? = nil,
        serverRevision: String? = nil,
        savedAt: Date = Date(),
        expectedFence: UInt64? = nil
    ) -> Bool {
        saveIfCurrent(
            payload,
            key: key,
            instanceId: instanceId,
            deviceId: deviceId,
            etag: etag,
            serverRevision: serverRevision,
            savedAt: savedAt,
            expectedFence: expectedFence,
            expectedSequence: nil
        )
    }

    private func saveIfCurrent<T: Codable & Sendable>(
        _ payload: T,
        key: String,
        instanceId: String,
        deviceId: String,
        etag: String?,
        serverRevision: String?,
        savedAt: Date,
        expectedFence: UInt64?,
        expectedSequence: UInt64?
    ) -> Bool {
        guard !instanceId.isEmpty, !deviceId.isEmpty, !key.isEmpty,
            savedAt.timeIntervalSince1970.isFinite
        else { return false }
        let scopeKey = Self.writeSequenceKey(instanceId: instanceId, deviceId: deviceId, key: key)
        let activeFence: UInt64? = lock.withLock { state in
            let currentFence = state.fences[instanceId] ?? 0
            if let expectedFence, currentFence != expectedFence {
                return nil
            }
            if let expectedSequence {
                guard state.writeSequences[scopeKey] == expectedSequence else { return nil }
            } else {
                state.writeSequences[scopeKey, default: 0] &+= 1
            }
            return currentFence
        }
        guard let activeFence else { return false }

        let canonicalEncoder = JSONEncoder()
        canonicalEncoder.dateEncodingStrategy = .iso8601
        canonicalEncoder.outputFormatting = [.sortedKeys]
        let canonical = CanonicalContent(
            schemaVersion: Self.currentSchemaVersion,
            instanceId: instanceId,
            deviceId: deviceId,
            key: key,
            etag: etag,
            serverRevision: serverRevision,
            payload: payload
        )
        guard let canonicalData = try? canonicalEncoder.encode(canonical) else {
            return false
        }
        let fingerprint = SavedFingerprint(
            contentDigest: Self.hexDigest(canonicalData),
            savedDay: Calendar.current.startOfDay(for: savedAt)
        )
        let dedupKey = DedupKey(instanceId: instanceId, deviceId: deviceId, key: key)
        let url = entryURL(instanceId: instanceId, deviceId: deviceId, key: key)
        if lastSavedFingerprints[dedupKey] == fingerprint, fileManager.fileExists(atPath: url.path) {
            return true
        }

        let encoder = JSONEncoder()
        encoder.dateEncodingStrategy = .iso8601
        let envelope = Envelope(
            schemaVersion: Self.currentSchemaVersion,
            instanceId: instanceId,
            deviceId: deviceId,
            key: key,
            etag: etag,
            savedAt: savedAt,
            serverRevision: serverRevision,
            payload: payload
        )
        guard let data = try? encoder.encode(envelope),
            data.count <= maxEntryBytes,
            data.count <= maxTotalBytesPerDevice
        else {
            return false
        }

        let stillCurrent = lock.withLock { state -> Bool in
            guard (state.fences[instanceId] ?? 0) == activeFence else { return false }
            if let expectedSequence, state.writeSequences[scopeKey] != expectedSequence {
                return false
            }
            return true
        }
        guard stillCurrent else { return false }

        let directory = deviceDirectory(instanceId: instanceId, deviceId: deviceId)
        do {
            try createProtectedDirectory(directory)
            try data.write(to: url, options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
            excludeFromBackup(url)
            lastSavedFingerprints[dedupKey] = fingerprint
            pruneDeviceDirectory(directory, preserving: url)
            return true
        } catch {
            lastSavedFingerprints[dedupKey] = nil
            return false
        }
    }

    func remove(key: String, instanceId: String, deviceId: String) {
        guard !instanceId.isEmpty, !deviceId.isEmpty, !key.isEmpty else { return }
        let scopeKey = Self.writeSequenceKey(instanceId: instanceId, deviceId: deviceId, key: key)
        lock.withLock { state in
            state.writeSequences[scopeKey, default: 0] &+= 1
        }
        lastSavedFingerprints[DedupKey(instanceId: instanceId, deviceId: deviceId, key: key)] = nil
        let url = entryURL(instanceId: instanceId, deviceId: deviceId, key: key)
        try? fileManager.removeItem(at: url)
    }

    func purge(instanceId: String) {
        guard !instanceId.isEmpty else { return }
        let prefix = "\(instanceId)|"
        lock.withLock { state in
            state.fences[instanceId, default: 0] &+= 1
            state.writeSequences = state.writeSequences.filter { !$0.key.hasPrefix(prefix) }
        }
        lastSavedFingerprints = lastSavedFingerprints.filter { $0.key.instanceId != instanceId }
        try? fileManager.removeItem(at: instanceDirectory(instanceId: instanceId))
    }

    func purge(instanceId: String, deviceId: String) {
        guard !instanceId.isEmpty, !deviceId.isEmpty else { return }
        let prefix = "\(instanceId)|\(deviceId)|"
        lock.withLock { state in
            state.fences[instanceId, default: 0] &+= 1
            state.writeSequences = state.writeSequences.filter { !$0.key.hasPrefix(prefix) }
        }
        lastSavedFingerprints = lastSavedFingerprints.filter {
            !($0.key.instanceId == instanceId && $0.key.deviceId == deviceId)
        }
        try? fileManager.removeItem(at: deviceDirectory(instanceId: instanceId, deviceId: deviceId))
    }

    private func pruneDeviceDirectory(_ directory: URL, preserving newest: URL) {
        let keys: Set<URLResourceKey> = [.contentModificationDateKey, .fileSizeKey, .isRegularFileKey]
        guard
            let urls = try? fileManager.contentsOfDirectory(
                at: directory,
                includingPropertiesForKeys: Array(keys),
                options: [.skipsHiddenFiles]
            )
        else { return }

        struct FileInfo {
            let url: URL
            let modifiedAt: Date
            let size: Int
        }

        var items: [FileInfo] = urls.compactMap { url in
            guard let values = try? url.resourceValues(forKeys: keys),
                values.isRegularFile == true
            else { return nil }
            return FileInfo(
                url: url,
                modifiedAt: values.contentModificationDate ?? .distantPast,
                size: values.fileSize ?? 0
            )
        }

        var totalBytes = items.reduce(0) { $0 + $1.size }
        guard items.count > maxEntriesPerDevice || totalBytes > maxTotalBytesPerDevice else { return }

        // Evict oldest files first, never evicting the entry just written.
        items.sort { $0.modifiedAt < $1.modifiedAt }
        let preservedPath = newest.standardizedFileURL.path
        var remainingCount = items.count
        for item in items {
            guard remainingCount > maxEntriesPerDevice || totalBytes > maxTotalBytesPerDevice else { break }
            if item.url.standardizedFileURL.path == preservedPath { continue }
            try? fileManager.removeItem(at: item.url)
            remainingCount -= 1
            totalBytes -= item.size
        }
    }

    private func createProtectedDirectory(_ url: URL) throws {
        try fileManager.createDirectory(
            at: url,
            withIntermediateDirectories: true,
            attributes: [.protectionKey: FileProtectionType.completeUntilFirstUserAuthentication]
        )
        excludeFromBackup(url)
    }

    private func excludeFromBackup(_ url: URL) {
        var resourceURL = url
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        try? resourceURL.setResourceValues(values)
    }

    private func instanceDirectory(instanceId: String) -> URL {
        root.appending(path: digest(instanceId), directoryHint: .isDirectory)
    }

    private func deviceDirectory(instanceId: String, deviceId: String) -> URL {
        instanceDirectory(instanceId: instanceId)
            .appending(path: digest(deviceId), directoryHint: .isDirectory)
    }

    private func entryURL(instanceId: String, deviceId: String, key: String) -> URL {
        deviceDirectory(instanceId: instanceId, deviceId: deviceId)
            .appending(path: "\(digest(key)).json")
    }

    private static func writeSequenceKey(instanceId: String, deviceId: String, key: String) -> String {
        "\(instanceId)|\(deviceId)|\(key)"
    }

    private static func hexDigest(_ data: Data) -> String {
        let hash = SHA256.hash(data: data)
        var bytes = [UInt8]()
        bytes.reserveCapacity(64)
        for byte in hash {
            bytes.append(hexDigits[Int(byte >> 4)])
            bytes.append(hexDigits[Int(byte & 0x0F)])
        }
        return String(decoding: bytes, as: UTF8.self)
    }

    private func digest(_ value: String) -> String {
        Self.hexDigest(Data(value.utf8))
    }
}
