import CryptoKit
import Foundation
import ImageIO
import os

/// Bounded on-disk durable Bot session window (newest 20 entries plus its
/// `(epoch, seq)` cursor) so cold-opening a Bot chat renders the conversation
/// immediately with zero skeleton flash.
struct AidenBotSessionDiskSnapshot: Codable, Equatable, Sendable {
    static let maxEntries = 20

    let botId: String
    let epoch: String
    let seq: Int
    let hasOlder: Bool
    let entries: [AidenBotSessionEntry]
    let savedAt: Date

    init(
        botId: String,
        epoch: String,
        seq: Int,
        hasOlder: Bool,
        entries: [AidenBotSessionEntry],
        savedAt: Date = aidenBotCacheNow()
    ) {
        self.botId = botId
        self.epoch = epoch
        self.seq = seq
        let trimmed = entries.count > Self.maxEntries
        self.hasOlder = hasOlder || trimmed
        self.entries = trimmed ? Array(entries.suffix(Self.maxEntries)) : entries
        self.savedAt = savedAt
    }
}

/// The bounded offline projection for one paired Mac. Credentials, private
/// paths, capability secrets, image bytes, and conversation history are never
/// members of this envelope.
struct AidenBotCacheSnapshot: Codable, Equatable, Sendable {
    var list: AidenBotList?
    var details: [AidenBotDetail]
    var conversations: AidenBotConversationPage?
    var catalog: AidenBotCapabilityCatalog?
    var catalogsByBotID: [String: AidenBotCapabilityCatalog]?
    var savedAt: Date

    init(
        list: AidenBotList? = nil,
        details: [AidenBotDetail] = [],
        conversations: AidenBotConversationPage? = nil,
        catalog: AidenBotCapabilityCatalog? = nil,
        catalogsByBotID: [String: AidenBotCapabilityCatalog]? = nil,
        savedAt: Date = aidenBotCacheNow()
    ) {
        self.list = list
        self.details = details
        self.conversations = conversations
        self.catalog = catalog
        self.catalogsByBotID = catalogsByBotID
        self.savedAt = savedAt
    }

    /// A generic catalog cannot represent a Bot's retained or private skills.
    /// Missing scoped data stays missing rather than borrowing another catalog.
    func catalog(forBotID botID: String?) -> AidenBotCapabilityCatalog? {
        if let botID { return catalogsByBotID?[botID] }
        return catalog
    }
}

/// A partial cache refresh. A `nil` member means that segment was not fetched
/// and the last-good value must be preserved. Callers that refresh the inbox,
/// for example, must not erase editor-owned capability or notice data.
struct AidenBotCacheSegments: Sendable {
    var list: AidenBotList?
    var details: [AidenBotDetail]?
    var conversations: AidenBotConversationPage?
    var catalog: AidenBotCapabilityCatalog?
    var catalogsByBotID: [String: AidenBotCapabilityCatalog]?

    init(
        list: AidenBotList? = nil,
        details: [AidenBotDetail]? = nil,
        conversations: AidenBotConversationPage? = nil,
        catalog: AidenBotCapabilityCatalog? = nil,
        catalogsByBotID: [String: AidenBotCapabilityCatalog]? = nil
    ) {
        self.list = list
        self.details = details
        self.conversations = conversations
        self.catalog = catalog
        self.catalogsByBotID = catalogsByBotID
    }

    func applying(
        to existing: AidenBotCacheSnapshot?,
        savedAt: Date
    ) -> AidenBotCacheSnapshot {
        let mergedDetails = details ?? existing?.details ?? []
        let mergedConversations = conversations ?? existing?.conversations
        let retainedBotIDs = list.map { Set($0.bots.map(\.id)) }
        let prunedDetails = retainedBotIDs.map { botIDs in
            mergedDetails.filter { botIDs.contains($0.id) }
        } ?? mergedDetails
        let prunedConversations = retainedBotIDs.flatMap { botIDs in
            mergedConversations.map { page in
                AidenBotConversationPage(
                    validatedSubsetOf: page,
                    retainingBotIDs: botIDs
                )
            }
        } ?? mergedConversations
        var scopedCatalogs = existing?.catalogsByBotID ?? [:]
        scopedCatalogs.merge(catalogsByBotID ?? [:]) { _, fresh in fresh }
        if let retainedBotIDs {
            scopedCatalogs = scopedCatalogs.filter { retainedBotIDs.contains($0.key) }
        }
        return AidenBotCacheSnapshot(
            list: list ?? existing?.list,
            details: prunedDetails,
            conversations: prunedConversations,
            catalog: catalog ?? existing?.catalog,
            catalogsByBotID: scopedCatalogs.isEmpty ? nil : scopedCatalogs,
            savedAt: savedAt
        )
    }
}

/// Device-local Bot cache isolated by public installation identity.
///
/// Every async refresh captures an Activation, and the cache keeps one per
/// machine, so activating B leaves A's activation current. Activating the same
/// machine again replaces its activation: selecting A, then B, then A leaves
/// the first A stale, so its completion cannot publish into the later A
/// activation merely because the instance ID matches. An activation carries its
/// own instance and device, so a write can't land under another machine's rows.
actor AidenBotCache {
    struct Activation: Equatable, Hashable, Sendable {
        fileprivate let instanceId: String
        fileprivate let deviceId: String
        fileprivate let generation: UInt64
    }

    static let shared = AidenBotCache()

    private struct Envelope: Codable {
        let version: Int
        let instanceId: String
        let deviceId: String
        let snapshot: AidenBotCacheSnapshot
    }

    private struct SessionEnvelope: Codable {
        let version: Int
        let instanceId: String
        let deviceId: String
        let snapshot: AidenBotSessionDiskSnapshot
    }

    private struct SessionFenceState: Sendable {
        var instanceFences: [String: UInt64] = [:]
        var botFences: [String: UInt64] = [:]
        var writeSequences: [String: UInt64] = [:]
    }

    private static let hexDigits: [UInt8] = Array("0123456789abcdef".utf8)

    private let root: URL
    private let fileManager: FileManager
    private let maximumEnvelopeBytes = 4 * 1_024 * 1_024
    private let maximumAvatarBytes = 4 * 1_048_576
    private let maximumSessionBytes = 256 * 1_024
    private let maximumSessionsPerDevice = 16
    private let sessionFenceLock = OSAllocatedUnfairLock(initialState: SessionFenceState())
    private struct Retained {
        let deviceId: String
        let generation: UInt64
    }

    /// The live activation of each machine, by instance ID.
    private var activations: [String: Retained] = [:]
    private var generation: UInt64 = 0

    init(root: URL? = nil, fileManager: FileManager = .default) {
        self.fileManager = fileManager
        if let root {
            self.root = root
        } else {
            let applicationSupport = fileManager.urls(
                for: .applicationSupportDirectory,
                in: .userDomainMask
            ).first ?? fileManager.temporaryDirectory
            self.root = applicationSupport
                .appending(path: "AidenOnTheGo", directoryHint: .isDirectory)
                .appending(path: "RemoteBotCache-v1", directoryHint: .isDirectory)
        }
    }

    @discardableResult
    func activate(instanceId: String, deviceId: String) -> Activation {
        generation &+= 1
        activations[instanceId] = Retained(deviceId: deviceId, generation: generation)
        return Activation(instanceId: instanceId, deviceId: deviceId, generation: generation)
    }

    /// Ends one machine's activation. Other machines keep theirs.
    func deactivate(instanceId: String) {
        activations[instanceId] = nil
    }

    func isCurrent(_ activation: Activation) -> Bool {
        guard let retained = activations[activation.instanceId] else { return false }
        return retained.deviceId == activation.deviceId && retained.generation == activation.generation
    }

    func load(instanceId: String, deviceId: String) -> AidenBotCacheSnapshot? {
        let url = snapshotURL(instanceId: instanceId, deviceId: deviceId)
        guard let attributes = try? fileManager.attributesOfItem(atPath: url.path),
              let size = attributes[.size] as? NSNumber,
              size.intValue <= maximumEnvelopeBytes,
              let data = try? Data(contentsOf: url, options: [.mappedIfSafe]),
              data.count <= maximumEnvelopeBytes,
              let envelope = try? JSONDecoder.aidenRemote().decode(Envelope.self, from: data),
              envelope.version == 1,
              envelope.instanceId == instanceId,
              envelope.deviceId == deviceId,
              Self.isValid(envelope.snapshot) else {
            return nil
        }
        return envelope.snapshot
    }

    /// Returns false without touching disk when the captured activation is
    /// stale. Callers should silently discard that network completion.
    @discardableResult
    func store(_ snapshot: AidenBotCacheSnapshot, activation: Activation) throws -> Bool {
        guard isCurrent(activation), Self.isValid(snapshot) else { return false }
        return try write(snapshot, activation: activation)
    }

    /// Atomically overlays only the freshly fetched segments on the last-good
    /// snapshot. Conversation pages must preserve the product invariant that
    /// each Bot owns at most one canonical chat.
    ///
    /// Returns the merged snapshot, or `nil` when the activation became stale
    /// or the combination would violate the cache's bounded projection rules.
    func mergeAndStore(
        _ segments: AidenBotCacheSegments,
        savedAt: Date = aidenBotCacheNow(),
        activation: Activation
    ) throws -> AidenBotCacheSnapshot? {
        guard isCurrent(activation) else { return nil }
        let existing = load(
            instanceId: activation.instanceId,
            deviceId: activation.deviceId
        )
        let merged = segments.applying(to: existing, savedAt: savedAt)
        guard Self.isValid(merged) else { return nil }
        guard try write(merged, activation: activation) else { return nil }
        return merged
    }

    func upsertDetailAndStore(
        _ detail: AidenBotDetail,
        instanceId: String,
        deviceId: String
    ) throws -> AidenBotCacheSnapshot? {
        let existing = load(instanceId: instanceId, deviceId: deviceId)
        var details = existing?.details ?? []
        details.removeAll { $0.id == detail.id }
        details.append(detail)
        return try mergeAndStore(
            AidenBotCacheSegments(details: details),
            instanceId: instanceId,
            deviceId: deviceId
        )
    }

    /// Forgets a permanently deleted Bot: its list row, detail, conversation,
    /// scoped catalog, durable session, and cached routines/memory snapshots.
    func removeBotAndStore(
        botId: String,
        instanceId: String,
        deviceId: String,
        readSnapshotCache: AidenReadSnapshotCache = .shared
    ) async throws -> AidenBotCacheSnapshot? {
        removeSession(instanceId: instanceId, deviceId: deviceId, botId: botId)
        await readSnapshotCache.remove(
            key: AidenReadSnapshotKey.botRoutines(botId: botId),
            instanceId: instanceId,
            deviceId: deviceId
        )
        await readSnapshotCache.remove(
            key: AidenReadSnapshotKey.botMemory(botId: botId),
            instanceId: instanceId,
            deviceId: deviceId
        )
        guard var snapshot = load(instanceId: instanceId, deviceId: deviceId) else { return nil }
        snapshot.list = try snapshot.list?.removing(botID: botId)
        snapshot.details.removeAll { $0.id == botId }
        snapshot.catalogsByBotID?[botId] = nil
        if let page = snapshot.conversations {
            snapshot.conversations = AidenBotConversationPage(
                validatedSubsetOf: page,
                retainingBotIDs: Set(page.conversations.map(\.botId)).subtracting([botId])
            )
        }
        snapshot.savedAt = aidenBotCacheNow()
        return try mergeAndStore(
            AidenBotCacheSegments(
                list: snapshot.list,
                details: snapshot.details,
                conversations: snapshot.conversations
            ),
            instanceId: instanceId,
            deviceId: deviceId
        )
    }

    /// Merges authoritative segments for an exact retained pairing without
    /// changing any machine's activation. Callers must hold
    /// `AidenRemoteCoordinator.withRetainedInstallationData` while using this
    /// entry point so removal or re-pair cannot race the write.
    func mergeAndStore(
        _ segments: AidenBotCacheSegments,
        savedAt: Date = aidenBotCacheNow(),
        instanceId: String,
        deviceId: String
    ) throws -> AidenBotCacheSnapshot? {
        let existing = load(instanceId: instanceId, deviceId: deviceId)
        let merged = segments.applying(to: existing, savedAt: savedAt)
        guard Self.isValid(merged) else { return nil }
        if let retained = activations[instanceId], retained.deviceId == deviceId {
            let activation = Activation(
                instanceId: instanceId,
                deviceId: deviceId,
                generation: retained.generation
            )
            guard try write(merged, activation: activation) else { return nil }
            return merged
        }

        let encoder = JSONEncoder()
        encoder.dateEncodingStrategy = .iso8601
        let data = try encoder.encode(Envelope(
            version: 1,
            instanceId: instanceId,
            deviceId: deviceId,
            snapshot: merged
        ))
        guard data.count <= maximumEnvelopeBytes else {
            throw CocoaError(.fileWriteOutOfSpace)
        }
        let url = snapshotURL(instanceId: instanceId, deviceId: deviceId)
        try createProtectedDirectory(url.deletingLastPathComponent())
        try data.write(to: url, options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
        return merged
    }

    @discardableResult
    private func write(
        _ snapshot: AidenBotCacheSnapshot,
        activation: Activation
    ) throws -> Bool {
        guard isCurrent(activation) else { return false }
        let encoder = JSONEncoder()
        encoder.dateEncodingStrategy = .iso8601
        let data = try encoder.encode(Envelope(
            version: 1,
            instanceId: activation.instanceId,
            deviceId: activation.deviceId,
            snapshot: snapshot
        ))
        guard data.count <= maximumEnvelopeBytes else {
            throw CocoaError(.fileWriteOutOfSpace)
        }
        let url = snapshotURL(instanceId: activation.instanceId, deviceId: activation.deviceId)
        try createProtectedDirectory(url.deletingLastPathComponent())
        guard isCurrent(activation) else { return false }
        try data.write(to: url, options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
        return true
    }

    func avatar(
        instanceId: String,
        deviceId: String,
        botId: String,
        assetRevision: String
    ) -> Data? {
        let url = avatarURL(
            instanceId: instanceId,
            deviceId: deviceId,
            botId: botId,
            assetRevision: assetRevision
        )
        guard let attributes = try? fileManager.attributesOfItem(atPath: url.path),
              let size = attributes[.size] as? NSNumber,
              size.intValue <= maximumAvatarBytes,
              let data = try? Data(contentsOf: url, options: [.mappedIfSafe]),
              Self.isCanonicalAvatar(data) else {
            try? fileManager.removeItem(at: url)
            return nil
        }
        return data
    }

    @discardableResult
    func storeAvatar(
        _ content: AidenBotAvatarContent,
        botId: String,
        activation: Activation
    ) throws -> Bool {
        guard isCurrent(activation), Self.isCanonicalAvatar(content.data) else { return false }
        let url = avatarURL(
            instanceId: activation.instanceId,
            deviceId: activation.deviceId,
            botId: botId,
            assetRevision: content.assetRevision
        )
        try createProtectedDirectory(url.deletingLastPathComponent())
        guard isCurrent(activation) else { return false }
        try content.data.write(
            to: url,
            options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication]
        )
        pruneAvatars(preserving: url)
        return true
    }

    /// Stores immutable canonical avatar bytes under an exact pairing scope
    /// without changing the shared cache activation generation. Callers must
    /// hold `AidenRemoteCoordinator.withRetainedInstallationData` while using
    /// this entry point so revocation/pairing removal cannot race the write.
    @discardableResult
    func storeAvatar(
        _ content: AidenBotAvatarContent,
        botId: String,
        instanceId: String,
        deviceId: String
    ) throws -> Bool {
        guard Self.isCanonicalAvatar(content.data) else { return false }
        let url = avatarURL(
            instanceId: instanceId,
            deviceId: deviceId,
            botId: botId,
            assetRevision: content.assetRevision
        )
        try createProtectedDirectory(url.deletingLastPathComponent())
        try content.data.write(
            to: url,
            options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication]
        )
        pruneAvatars(preserving: url)
        return true
    }

    /// Removes every cached generated photo for one Bot in one exact pairing.
    /// The semantic avatar remains available through the ordinary Bot DTO.
    func removeAvatars(instanceId: String, deviceId: String, botId: String) {
        let directory = deviceDirectory(instanceId: instanceId, deviceId: deviceId)
            .appending(path: "avatars", directoryHint: .isDirectory)
            .appending(path: digest(botId), directoryHint: .isDirectory)
        try? fileManager.removeItem(at: directory)
    }

    func purge(instanceId: String) {
        activations[instanceId] = nil
        if !instanceId.isEmpty {
            let prefix = "\(instanceId)|"
            sessionFenceLock.withLock { state in
                state.instanceFences[instanceId, default: 0] &+= 1
                state.writeSequences = state.writeSequences.filter { !$0.key.hasPrefix(prefix) }
            }
        }
        try? fileManager.removeItem(at: instanceDirectory(instanceId: instanceId))
    }

    // MARK: - Durable Bot session disk SWR

    nonisolated func currentSessionFence(
        instanceId: String,
        deviceId: String,
        botId: String
    ) -> (instance: UInt64, bot: UInt64) {
        let scopeKey = Self.sessionScopeKey(instanceId: instanceId, deviceId: deviceId, botId: botId)
        return sessionFenceLock.withLock { state in
            (
                instance: state.instanceFences[instanceId] ?? 0,
                bot: state.botFences[scopeKey] ?? 0
            )
        }
    }

    nonisolated func invalidateSessionFence(
        instanceId: String,
        deviceId: String,
        botId: String
    ) {
        guard !instanceId.isEmpty, !deviceId.isEmpty, !botId.isEmpty else { return }
        let scopeKey = Self.sessionScopeKey(instanceId: instanceId, deviceId: deviceId, botId: botId)
        sessionFenceLock.withLock { state in
            state.botFences[scopeKey, default: 0] &+= 1
            state.writeSequences[scopeKey, default: 0] &+= 1
        }
    }

    nonisolated func enqueueSaveSession(
        _ snapshot: AidenBotSessionDiskSnapshot,
        instanceId: String,
        deviceId: String
    ) {
        guard !instanceId.isEmpty, !deviceId.isEmpty,
              !snapshot.botId.isEmpty, !snapshot.epoch.isEmpty else { return }
        let scopeKey = Self.sessionScopeKey(instanceId: instanceId, deviceId: deviceId, botId: snapshot.botId)
        let (instanceFence, botFence, sequence) = sessionFenceLock.withLock { state -> (UInt64, UInt64, UInt64) in
            let instanceFence = state.instanceFences[instanceId] ?? 0
            let botFence = state.botFences[scopeKey] ?? 0
            let nextSequence = (state.writeSequences[scopeKey] ?? 0) &+ 1
            state.writeSequences[scopeKey] = nextSequence
            return (instanceFence, botFence, nextSequence)
        }
        Task {
            _ = await self.saveSessionIfCurrent(
                snapshot,
                instanceId: instanceId,
                deviceId: deviceId,
                expectedInstanceFence: instanceFence,
                expectedBotFence: botFence,
                expectedSequence: sequence
            )
        }
    }

    func loadSession(
        instanceId: String,
        deviceId: String,
        botId: String
    ) -> AidenBotSessionDiskSnapshot? {
        guard !instanceId.isEmpty, !deviceId.isEmpty, !botId.isEmpty else { return nil }
        let url = sessionURL(instanceId: instanceId, deviceId: deviceId, botId: botId)
        guard fileManager.fileExists(atPath: url.path) else { return nil }
        guard let attributes = try? fileManager.attributesOfItem(atPath: url.path),
              let size = attributes[.size] as? NSNumber,
              size.intValue <= maximumSessionBytes,
              let data = try? Data(contentsOf: url, options: [.mappedIfSafe]),
              data.count <= maximumSessionBytes,
              let envelope = try? JSONDecoder.aidenRemote().decode(SessionEnvelope.self, from: data),
              envelope.version == 1,
              envelope.instanceId == instanceId,
              envelope.deviceId == deviceId,
              envelope.snapshot.botId == botId,
              !envelope.snapshot.epoch.isEmpty,
              envelope.snapshot.entries.count <= AidenBotSessionDiskSnapshot.maxEntries else {
            try? fileManager.removeItem(at: url)
            return nil
        }
        return envelope.snapshot
    }

    @discardableResult
    func saveSession(
        _ snapshot: AidenBotSessionDiskSnapshot,
        instanceId: String,
        deviceId: String,
        expectedInstanceFence: UInt64? = nil,
        expectedBotFence: UInt64? = nil
    ) -> Bool {
        saveSessionIfCurrent(
            snapshot,
            instanceId: instanceId,
            deviceId: deviceId,
            expectedInstanceFence: expectedInstanceFence,
            expectedBotFence: expectedBotFence,
            expectedSequence: nil
        )
    }

    private func saveSessionIfCurrent(
        _ snapshot: AidenBotSessionDiskSnapshot,
        instanceId: String,
        deviceId: String,
        expectedInstanceFence: UInt64?,
        expectedBotFence: UInt64?,
        expectedSequence: UInt64?
    ) -> Bool {
        guard !instanceId.isEmpty, !deviceId.isEmpty,
              !snapshot.botId.isEmpty, !snapshot.epoch.isEmpty else { return false }
        let scopeKey = Self.sessionScopeKey(instanceId: instanceId, deviceId: deviceId, botId: snapshot.botId)
        let activeFences: (instance: UInt64, bot: UInt64)? = sessionFenceLock.withLock { state in
            let currentInstanceFence = state.instanceFences[instanceId] ?? 0
            let currentBotFence = state.botFences[scopeKey] ?? 0
            if let expectedInstanceFence, currentInstanceFence != expectedInstanceFence {
                return nil
            }
            if let expectedBotFence, currentBotFence != expectedBotFence {
                return nil
            }
            if let expectedSequence {
                guard state.writeSequences[scopeKey] == expectedSequence else { return nil }
            } else {
                state.writeSequences[scopeKey, default: 0] &+= 1
            }
            return (currentInstanceFence, currentBotFence)
        }
        guard let activeFences else { return false }

        let encoder = JSONEncoder()
        encoder.dateEncodingStrategy = .iso8601

        // Encode an empty SessionEnvelope once to measure exact base overhead,
        // then encode each candidate entry at most once walking backward from
        // newest until cumulative size exceeds the 256 KiB cap.
        let emptySnapshot = AidenBotSessionDiskSnapshot(
            botId: snapshot.botId,
            epoch: snapshot.epoch,
            seq: snapshot.seq,
            hasOlder: snapshot.hasOlder,
            entries: [],
            savedAt: snapshot.savedAt
        )
        let emptyEnvelope = SessionEnvelope(
            version: 1,
            instanceId: instanceId,
            deviceId: deviceId,
            snapshot: emptySnapshot
        )
        guard let baseData = try? encoder.encode(emptyEnvelope),
              baseData.count <= maximumSessionBytes else {
            return false
        }

        let data: Data
        if snapshot.entries.isEmpty {
            data = baseData
        } else {
            var totalBytes = baseData.count
            var keptCount = 0
            for entry in snapshot.entries.reversed() {
                guard let entryData = try? encoder.encode(entry) else { return false }
                let additionalBytes = entryData.count + (keptCount > 0 ? 1 : 0)
                if totalBytes + additionalBytes > maximumSessionBytes {
                    if keptCount == 0 {
                        // Even the single newest entry exceeds the 256 KiB cap.
                        return false
                    }
                    break
                }
                totalBytes += additionalBytes
                keptCount += 1
            }
            let trimmed = keptCount < snapshot.entries.count
            let keptEntries = trimmed ? Array(snapshot.entries.suffix(keptCount)) : snapshot.entries
            let bounded = AidenBotSessionDiskSnapshot(
                botId: snapshot.botId,
                epoch: snapshot.epoch,
                seq: snapshot.seq,
                hasOlder: snapshot.hasOlder || trimmed,
                entries: keptEntries,
                savedAt: snapshot.savedAt
            )
            let finalEnvelope = SessionEnvelope(
                version: 1,
                instanceId: instanceId,
                deviceId: deviceId,
                snapshot: bounded
            )
            guard let finalData = try? encoder.encode(finalEnvelope),
                  finalData.count <= maximumSessionBytes else {
                return false
            }
            data = finalData
        }

        let stillCurrent = sessionFenceLock.withLock { state -> Bool in
            guard (state.instanceFences[instanceId] ?? 0) == activeFences.instance,
                  (state.botFences[scopeKey] ?? 0) == activeFences.bot else {
                return false
            }
            if let expectedSequence, state.writeSequences[scopeKey] != expectedSequence {
                return false
            }
            return true
        }
        guard stillCurrent else { return false }

        let url = sessionURL(instanceId: instanceId, deviceId: deviceId, botId: snapshot.botId)
        do {
            try createProtectedDirectory(url.deletingLastPathComponent())
            try data.write(to: url, options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
            var protectedURL = url
            var values = URLResourceValues()
            values.isExcludedFromBackup = true
            try? protectedURL.setResourceValues(values)
            pruneSessions(in: url.deletingLastPathComponent(), preserving: url)
            return true
        } catch {
            return false
        }
    }

    func removeSession(instanceId: String, deviceId: String, botId: String) {
        guard !instanceId.isEmpty, !deviceId.isEmpty, !botId.isEmpty else { return }
        let scopeKey = Self.sessionScopeKey(instanceId: instanceId, deviceId: deviceId, botId: botId)
        sessionFenceLock.withLock { state in
            state.botFences[scopeKey, default: 0] &+= 1
            state.writeSequences[scopeKey, default: 0] &+= 1
        }
        try? fileManager.removeItem(at: sessionURL(instanceId: instanceId, deviceId: deviceId, botId: botId))
    }

    private static func sessionScopeKey(instanceId: String, deviceId: String, botId: String) -> String {
        "\(instanceId)|\(deviceId)|\(botId)"
    }

    private func sessionURL(instanceId: String, deviceId: String, botId: String) -> URL {
        deviceDirectory(instanceId: instanceId, deviceId: deviceId)
            .appending(path: "sessions", directoryHint: .isDirectory)
            .appending(path: "\(digest(botId)).json")
    }

    private func pruneSessions(in directory: URL, preserving newest: URL) {
        let keys: Set<URLResourceKey> = [.contentModificationDateKey, .isRegularFileKey]
        guard let urls = try? fileManager.contentsOfDirectory(
            at: directory,
            includingPropertiesForKeys: Array(keys),
            options: [.skipsHiddenFiles]
        ) else { return }
        let files: [(url: URL, modifiedAt: Date)] = urls.compactMap { url in
            guard let values = try? url.resourceValues(forKeys: keys),
                  values.isRegularFile == true else { return nil }
            return (url, values.contentModificationDate ?? .distantPast)
        }
        guard files.count > maximumSessionsPerDevice else { return }
        let preservedPath = newest.standardizedFileURL.path
        var remaining = files.count
        for file in files.sorted(by: { $0.modifiedAt < $1.modifiedAt }) {
            guard remaining > maximumSessionsPerDevice else { break }
            if file.url.standardizedFileURL.path == preservedPath { continue }
            try? fileManager.removeItem(at: file.url)
            remaining -= 1
        }
    }

    private static func isValid(_ snapshot: AidenBotCacheSnapshot) -> Bool {
        let details = snapshot.details
        guard details.count <= 256,
              Set(details.map(\.id)).count == details.count,
              snapshot.savedAt.timeIntervalSince1970.isFinite else {
            return false
        }
        let scopedIDs = Array((snapshot.catalogsByBotID ?? [:]).keys)
        guard scopedIDs.count <= 256, scopedIDs.allSatisfy({
            !$0.isEmpty && $0.unicodeScalars.count <= AidenRemoteProtocol.maxBotIdentifierLength
                && $0.range(of: "^[A-Za-z0-9._:-]+$", options: .regularExpression) == ($0.startIndex..<$0.endIndex)
        }) else { return false }
        if let list = snapshot.list {
            let listed = Set(list.bots.map(\.id))
            guard scopedIDs.allSatisfy(listed.contains) else { return false }
            guard details.allSatisfy({ listed.contains($0.id) }) else { return false }
        }
        if let conversations = snapshot.conversations {
            guard Set(conversations.conversations.map(\.botId)).count
                    == conversations.conversations.count else {
                return false
            }
            if let list = snapshot.list {
                let listed = Set(list.bots.map(\.id))
                guard conversations.conversations.allSatisfy({ listed.contains($0.botId) }) else {
                    return false
                }
            }
        }
        return true
    }

    private static func isCanonicalAvatar(_ data: Data) -> Bool {
        guard !data.isEmpty, data.count <= 4 * 1_048_576, data.count >= 24,
              data.prefix(8).elementsEqual([137, 80, 78, 71, 13, 10, 26, 10]),
              data[12..<16].elementsEqual([73, 72, 68, 82]),
              [UInt8](data.suffix(12)) == [0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130],
              let source = CGImageSourceCreateWithData(data as CFData, nil),
              CGImageSourceGetType(source) as String? == "public.png",
              CGImageSourceGetCount(source) == 1,
              CGImageSourceGetStatus(source) == .statusComplete,
              CGImageSourceGetStatusAtIndex(source, 0) == .statusComplete,
              let properties = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any],
              properties[kCGImagePropertyPixelWidth] as? Int == 512,
              properties[kCGImagePropertyPixelHeight] as? Int == 512,
              let pngProperties = properties[kCGImagePropertyPNGDictionary] as? [CFString: Any],
              pngProperties[kCGImagePropertyAPNGLoopCount] == nil,
              pngProperties[kCGImagePropertyAPNGDelayTime] == nil,
              pngProperties[kCGImagePropertyAPNGUnclampedDelayTime] == nil,
              CGImageSourceCreateThumbnailAtIndex(source, 0, [
                  kCGImageSourceCreateThumbnailFromImageAlways: true,
                  kCGImageSourceCreateThumbnailWithTransform: true,
                  kCGImageSourceThumbnailMaxPixelSize: 2,
                  kCGImageSourceShouldCacheImmediately: true,
              ] as CFDictionary) != nil else {
            return false
        }
        return true
    }

    private func createProtectedDirectory(_ url: URL) throws {
        try fileManager.createDirectory(
            at: url,
            withIntermediateDirectories: true,
            attributes: [.protectionKey: FileProtectionType.completeUntilFirstUserAuthentication]
        )
        var protectedURL = url
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        try protectedURL.setResourceValues(values)
    }

    private func snapshotURL(instanceId: String, deviceId: String) -> URL {
        deviceDirectory(instanceId: instanceId, deviceId: deviceId).appending(path: "snapshot.json")
    }

    private func avatarURL(
        instanceId: String,
        deviceId: String,
        botId: String,
        assetRevision: String
    ) -> URL {
        deviceDirectory(instanceId: instanceId, deviceId: deviceId)
            .appending(path: "avatars", directoryHint: .isDirectory)
            .appending(path: digest(botId), directoryHint: .isDirectory)
            .appending(path: "\(digest(assetRevision)).png")
    }

    private func instanceDirectory(instanceId: String) -> URL {
        root.appending(path: digest(instanceId), directoryHint: .isDirectory)
    }

    private func deviceDirectory(instanceId: String, deviceId: String) -> URL {
        instanceDirectory(instanceId: instanceId)
            .appending(path: digest(deviceId), directoryHint: .isDirectory)
    }

    private func digest(_ value: String) -> String {
        let hash = SHA256.hash(data: Data(value.utf8))
        var bytes = [UInt8]()
        bytes.reserveCapacity(64)
        for byte in hash {
            bytes.append(Self.hexDigits[Int(byte >> 4)])
            bytes.append(Self.hexDigits[Int(byte & 0x0F)])
        }
        return String(decoding: bytes, as: UTF8.self)
    }

    private func pruneAvatars(preserving: URL) {
        let directory = preserving.deletingLastPathComponent()
        let files = (try? fileManager.contentsOfDirectory(
            at: directory,
            includingPropertiesForKeys: nil
        )) ?? []
        for file in files where file.standardizedFileURL != preserving.standardizedFileURL {
            try? fileManager.removeItem(at: file)
        }
    }
}

/// The cache encodes dates with `.iso8601` (whole seconds), so a timestamp it
/// stamps is truncated to whole seconds: an in-memory snapshot and its reloaded
/// copy compare equal.
func aidenBotCacheNow() -> Date {
    Date(timeIntervalSince1970: Date().timeIntervalSince1970.rounded(.down))
}
