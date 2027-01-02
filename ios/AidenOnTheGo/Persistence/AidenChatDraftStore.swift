import CryptoKit
import Foundation

/// Protected, device-local text drafts shared by Workspace and Bot chats.
/// Attachments and credentials deliberately remain outside this store.
actor AidenChatDraftStore {
    struct Session: Equatable, Hashable, Sendable {
        fileprivate let instanceId: String
        fileprivate let chatId: String
        fileprivate let generation: UInt64
    }

    struct PendingSend: Codable, Equatable, Sendable {
        let deviceId: String
        let request: AidenTurnStart
        let key: UUID
        let createdAt: Date
        let attachments: [AidenAttachmentReference]
        var streamId: String? = nil
        var inputMode: AidenStreamInputMode? = nil
        /// Captured when the send was built: it was a new chat's first send
        /// or carried an unsent pick, so the Mac should keep its level as the
        /// chat's own. A retry reads this instead of asking again, since a
        /// refresh can fill the chat before the retry is accepted. Absent in
        /// records saved before it existed, which reads as false.
        var keepsSelection: Bool? = nil
        /// Captured with `keepsSelection`: the send carried no pick of the
        /// person's, so what it asks the chat to keep is where a new chat
        /// starts. A send built before `GET /models` answered names no level;
        /// the phone resolves this intent against the catalog once it lands,
        /// never against the chat its optimistic message has since filled.
        var startsWhereNewChatsStart: Bool? = nil
        /// Captured with `startsWhereNewChatsStart`: the choice new chats on
        /// this Mac started with on this phone when the send was built. The
        /// phone resolves the send's intent from this frozen choice, never
        /// from the remembered one, which a pick in another new chat can
        /// change while this send waits. Nil when there was none: the send
        /// then carried nothing and the Mac picked the level when it ran the
        /// turn, so nothing is held. Absent in records saved before it
        /// existed, which reads the same.
        var newChatStart: AidenChatModelSelection? = nil
        func canRetry(at now: Date = Date()) -> Bool {
            let age = now.timeIntervalSince(createdAt)
            return age >= 0 && age < 24 * 60 * 60
        }
    }

    func loadPendingSend(session: Session, deviceId: String) throws -> PendingSend? {
        guard isCurrent(session) else { return nil }
        let url = attemptURL(session)
        guard fileManager.fileExists(atPath: url.path) else { return nil }
        let attributes = try fileManager.attributesOfItem(atPath: url.path)
        guard ((attributes[.size] as? NSNumber)?.intValue ?? Int.max) <= maximumDraftBytes else {
            throw AidenRemoteClientError.invalidResponse
        }
        let data = try Data(contentsOf: url)
        let pending = try JSONDecoder().decode(PendingSend.self, from: data)
        guard (pending.streamId == nil) == (pending.inputMode == nil) else {
            throw AidenRemoteClientError.invalidResponse
        }
        return pending.deviceId == deviceId ? pending : nil
    }

    func savePendingSend(_ pending: PendingSend?, session: Session) throws {
        guard isCurrent(session), !Task.isCancelled else { throw CancellationError() }
        let url = attemptURL(session)
        guard let pending else {
            if fileManager.fileExists(atPath: url.path) { try fileManager.removeItem(at: url) }
            return
        }
        if let existing = try loadPendingSend(session: session, deviceId: pending.deviceId), existing != pending {
            throw AidenRemoteClientError.invalidResponse
        }
        let data = try JSONEncoder().encode(pending)
        guard data.count <= maximumDraftBytes else { throw AidenRemoteContractError.payloadTooLarge }
        try prepareDirectory(for: url)
        try data.write(to: url, options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
    }

    func settlePendingSend(key: UUID, session: Session) {
        let url = attemptURL(session)
        guard let data = try? Data(contentsOf: url), data.count <= maximumDraftBytes,
            let pending = try? JSONDecoder().decode(PendingSend.self, from: data), pending.key == key
        else { return }
        try? fileManager.removeItem(at: url)
    }

    /// Removes an admitted run input from the saved draft, if the saved draft
    /// is still `original`, the draft the input was submitted from. Like
    /// `settlePendingSend`, it accepts an older session: the Mac admitted the
    /// text under this pairing, so the draft must not offer it again whichever
    /// screen is current now. A draft saved since (text typed after the
    /// composer cleared, even one starting the same way) is not touched, and
    /// nothing is written when no draft is saved.
    func consumeDraft(submitted: String, from original: String, session: Session) {
        let url = fileURL(instanceId: session.instanceId, chatId: session.chatId)
        guard let data = try? Data(contentsOf: url), data.count <= maximumDraftBytes,
            let envelope = try? JSONDecoder().decode(Envelope.self, from: data),
            envelope.version == 1, envelope.instanceId == session.instanceId, envelope.chatId == session.chatId,
            envelope.text == original
        else { return }
        let remaining = AidenRunInputPresentation.consumedDraft(submitted: submitted, current: envelope.text)
        guard remaining != envelope.text else { return }
        if remaining.isEmpty {
            try? fileManager.removeItem(at: url)
            return
        }
        guard
            let next = try? JSONEncoder().encode(
                Envelope(
                    version: 1, instanceId: session.instanceId, chatId: session.chatId, text: remaining
                ))
        else { return }
        do {
            try prepareDirectory(for: url)
            try next.write(to: url, options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
        } catch {
            AidenDiagnostics.record(.cache, event: .cacheFailed, outcome: .failed, code: .unknown)
        }
    }

    private func attemptURL(_ session: Session) -> URL {
        instanceDirectory(instanceId: session.instanceId).appending(
            path: "\(aidenSHA256Hex(session.chatId)).attempt.json")
    }

    static let shared: AidenChatDraftStore = {
        #if DEBUG
            // A demo run starts with no drafts and keeps its own out of the
            // person's real ones, so one run's words never reach the next.
            if AidenDemoScenario.requested(in: ProcessInfo.processInfo.arguments) != nil {
                return AidenChatDraftStore(
                    root: FileManager.default.temporaryDirectory
                        .appending(path: "AidenDemoDrafts-\(UUID().uuidString)", directoryHint: .isDirectory))
            }
        #endif
        return AidenChatDraftStore()
    }()

    private struct Envelope: Codable {
        let version: Int
        let instanceId: String
        let chatId: String
        let text: String
    }

    private let beforeWrite: (@Sendable () async -> Void)?
    private let excludeFromBackup: @Sendable (URL) throws -> Void
    private let root: URL
    private let fileManager: FileManager
    private let maximumDraftScalars = 100_000
    private let maximumDraftBytes = 400_000
    private var generations: [String: UInt64] = [:]

    init(
        root: URL? = nil, beforeWrite: (@Sendable () async -> Void)? = nil, fileManager: FileManager = .default,
        excludeFromBackup: @escaping @Sendable (URL) throws -> Void = { url in
            var excludedURL = url
            var values = URLResourceValues()
            values.isExcludedFromBackup = true
            try excludedURL.setResourceValues(values)
        }
    ) {
        self.excludeFromBackup = excludeFromBackup
        self.beforeWrite = beforeWrite
        self.fileManager = fileManager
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
                .appending(path: "ChatDrafts-v1", directoryHint: .isDirectory)
        }
        Self.migrateExistingRoot(self.root, fileManager: fileManager, excludeFromBackup: excludeFromBackup)
    }

    /// Called unconditionally by app startup, even when no conversation is opened.
    func migrateExistingStorage() {
        Self.migrateExistingRoot(root, fileManager: fileManager, excludeFromBackup: excludeFromBackup)
    }

    private static func migrateExistingRoot(
        _ root: URL, fileManager: FileManager,
        excludeFromBackup: (URL) throws -> Void
    ) {
        guard fileManager.fileExists(atPath: root.path) else { return }
        do { try prepareRoot(root, fileManager: fileManager, excludeFromBackup: excludeFromBackup) } catch {
            AidenDiagnostics.record(.cache, event: .cacheFailed, outcome: .failed, code: .unknown)
        }
    }

    private static func prepareRoot(
        _ root: URL, fileManager: FileManager,
        excludeFromBackup: (URL) throws -> Void
    ) throws {
        let protection: [FileAttributeKey: Any] = [
            .protectionKey: FileProtectionType.completeUntilFirstUserAuthentication
        ]
        try fileManager.createDirectory(at: root, withIntermediateDirectories: true, attributes: protection)
        try fileManager.setAttributes(protection, ofItemAtPath: root.path)
        try excludeFromBackup(root)
    }

    private func prepareDirectory(for url: URL) throws {
        try Self.prepareRoot(root, fileManager: fileManager, excludeFromBackup: excludeFromBackup)
        try fileManager.createDirectory(
            at: url.deletingLastPathComponent(), withIntermediateDirectories: true,
            attributes: [.protectionKey: FileProtectionType.completeUntilFirstUserAuthentication])
    }

    func beginSession(instanceId: String, chatId: String) -> Session {
        let key = sessionKey(instanceId: instanceId, chatId: chatId)
        let generation = (generations[key] ?? 0) &+ 1
        generations[key] = generation
        return Session(instanceId: instanceId, chatId: chatId, generation: generation)
    }

    func load(session: Session) -> String? {
        guard isCurrent(session) else { return nil }
        let url = fileURL(instanceId: session.instanceId, chatId: session.chatId)
        guard let attributes = try? fileManager.attributesOfItem(atPath: url.path),
            let size = attributes[.size] as? NSNumber,
            size.intValue <= maximumDraftBytes,
            let data = try? Data(contentsOf: url, options: [.mappedIfSafe]),
            data.count <= maximumDraftBytes,
            let envelope = try? JSONDecoder().decode(Envelope.self, from: data),
            envelope.version == 1,
            envelope.instanceId == session.instanceId,
            envelope.chatId == session.chatId,
            isBounded(envelope.text)
        else {
            return nil
        }
        return envelope.text
    }

    @discardableResult
    func save(_ text: String, session: Session) async throws -> Bool {
        await beforeWrite?()
        guard !Task.isCancelled, isCurrent(session), isBounded(text) else { return false }
        if text.isEmpty {
            try? fileManager.removeItem(at: fileURL(instanceId: session.instanceId, chatId: session.chatId))
            return true
        }
        let data = try JSONEncoder().encode(
            Envelope(
                version: 1,
                instanceId: session.instanceId,
                chatId: session.chatId,
                text: text
            ))
        guard data.count <= maximumDraftBytes else { return false }
        let url = fileURL(instanceId: session.instanceId, chatId: session.chatId)
        try prepareDirectory(for: url)
        guard !Task.isCancelled, isCurrent(session) else { return false }
        try data.write(to: url, options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
        return true
    }

    func remove(instanceId: String, chatId: String) {
        let session = Session(instanceId: instanceId, chatId: chatId, generation: 0)
        try? fileManager.removeItem(at: attemptURL(session))
        invalidate(instanceId: instanceId, chatId: chatId)
        try? fileManager.removeItem(at: fileURL(instanceId: instanceId, chatId: chatId))
    }

    func purge(instanceId: String) {
        let prefix = "\(instanceId)\u{1f}"
        let matchingKeys = generations.keys.filter { $0.hasPrefix(prefix) }
        for key in matchingKeys {
            generations[key, default: 0] &+= 1
        }
        try? fileManager.removeItem(at: instanceDirectory(instanceId: instanceId))
    }

    private func invalidate(instanceId: String, chatId: String) {
        generations[sessionKey(instanceId: instanceId, chatId: chatId), default: 0] &+= 1
    }

    private func isCurrent(_ session: Session) -> Bool {
        generations[sessionKey(instanceId: session.instanceId, chatId: session.chatId)] == session.generation
    }

    private func isBounded(_ text: String) -> Bool {
        text.unicodeScalars.count <= maximumDraftScalars && text.utf8.count <= maximumDraftBytes
    }

    private func sessionKey(instanceId: String, chatId: String) -> String {
        "\(instanceId)\u{1f}\(chatId)"
    }

    private func fileURL(instanceId: String, chatId: String) -> URL {
        instanceDirectory(instanceId: instanceId).appending(path: "\(aidenSHA256Hex(chatId)).json")
    }

    private func instanceDirectory(instanceId: String) -> URL {
        root.appending(path: aidenSHA256Hex(instanceId), directoryHint: .isDirectory)
    }
}

func aidenSHA256Hex(_ value: String) -> String {
    SHA256.hash(data: Data(value.utf8)).map { String(format: "%02x", $0) }.joined()
}

func aidenSHA256Hex(_ parts: [String]) -> String {
    aidenSHA256Hex(parts.joined(separator: "\u{1f}"))
}
