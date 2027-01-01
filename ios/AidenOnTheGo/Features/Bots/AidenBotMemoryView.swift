import Observation
import SwiftUI

/// The copy shared with desktop and Android for Profile → Memory.
enum AidenBotMemoryCopy {
    static let title = "Memory"
    static let aboutYou = "About you"
    static let forgetAll = "Forget everything"
    static let cantBeUndone = "This can’t be undone."
    static let unreadableTitle = "Memory couldn’t be read"
    static let blocked = "This can’t be saved because it looks like a password or an instruction to the Bot."
    static let entryChanged = "This memory changed since you opened it. Close this and try again."
    static let notSaved = "That change wasn’t saved. Please try again."
    static let notCleared = "Memory wasn’t cleared. Please try again."
    static let couldNotLoad = "Memory couldn’t be loaded."
    static let nothingYetCount = "Nothing yet"
    static let unreadableCount = "Couldn’t be read"
    static let edit = "Edit"
    static let delete = "Delete"
    static let save = "Save"
    static let howToChange = "Tap a line to change or delete it."

    static func notesTitle(botName: String) -> String { "\(botName)’s notes" }

    static func aboutYouEmpty(botName: String) -> String {
        "Nothing yet. Tell \(botName) something to remember, like “I’m vegetarian.”"
    }

    static func notesEmpty(botName: String) -> String {
        "Nothing yet. \(botName) keeps notes here as it helps you."
    }

    static func forgetConfirmation(botName: String) -> String {
        "Forget everything \(botName) remembers?"
    }

    static func unreadableDetail(botName: String) -> String {
        "Its files may be damaged. Choose Forget everything to start \(botName)’s memory fresh."
    }

    static func overBudget(group: String) -> String {
        "That would make “\(group)” too long. Shorten it, or delete something else first."
    }

    static func usage(used: Int, limit: Int, locale: Locale = .current) -> String {
        let format = IntegerFormatStyle<Int>.number.locale(locale)
        return "\(used.formatted(format)) of \(limit.formatted(format)) characters"
    }

    /// How full a group is, once that is worth saying: near its limit or past it.
    static func visibleUsage(_ group: AidenBotMemoryGroup, locale: Locale = .current) -> String? {
        guard group.limitChars > 0, group.usedChars * 10 >= group.limitChars * 9 else { return nil }
        return usage(used: group.usedChars, limit: group.limitChars, locale: locale)
    }

    /// The quiet count on the Profile row.
    static func count(_ memory: AidenBotMemory) -> String {
        guard memory.readable else { return unreadableCount }
        switch memory.entryCount {
        case 0: return nothingYetCount
        case let count: return "\(count)"
        }
    }

    static func groupTitle(_ target: AidenBotMemoryTarget, botName: String) -> String {
        switch target {
        case .user: aboutYou
        case .memory: notesTitle(botName: botName)
        }
    }
}

/// The network surface Memory needs. `AidenRemoteClient` provides it; tests
/// substitute a fake.
protocol AidenBotMemoryTransport: Sendable {
    func botMemory(botId: String) async throws -> AidenBotMemory
    func editBotMemory(
        botId: String,
        request: AidenBotMemoryEditRequest,
        idempotencyKey: UUID
    ) async throws -> AidenBotMemory
}

extension AidenRemoteClient: AidenBotMemoryTransport {}

/// One edit, laid over what the Mac last said it holds.
struct AidenBotMemoryChange: AidenPendingEdit {
    let edit: AidenBotMemoryEdit

    func applied(to memory: AidenBotMemory) -> AidenBotMemory { memory.applying(edit) ?? memory }
}

/// Loads a Bot's memory and applies the person's edits. Each edit shows at
/// once and goes to the Mac in order (R15). One that fails is taken out and the
/// view read again, because the Mac's error bodies carry none; the others stay.
@MainActor
@Observable
final class AidenBotMemoryModel {
    let botID: String
    private(set) var botName: String
    private let transport: any AidenBotMemoryTransport

    private(set) var memory: AidenBotMemory?
    private(set) var isLoading = false
    /// An edit is on its way to the Mac.
    private(set) var isMutating = false
    /// A load failure, shown in place of the page.
    private(set) var loadError: String?
    /// A failed delete or erase, shown as an alert on the page.
    var errorMessage: String?

    /// The values above are these two's, written only when they change.
    @ObservationIgnored private var edits = AidenPendingEdits<AidenBotMemoryChange>()
    @ObservationIgnored private var reading = AidenReadPhase<Void>()
    @ObservationIgnored private let cacheScope: (instanceId: String, deviceId: String)?
    @ObservationIgnored private let readSnapshotCache: AidenReadSnapshotCache
    @ObservationIgnored private var retainedEdit: (edit: AidenBotMemoryEdit, key: UUID)?
    /// The newest edit; the next one waits for it. Leaving the page doesn't
    /// stop edits already made: each one still goes to the Mac in order.
    @ObservationIgnored private var lane: Task<String?, Never>?

    init(
        botID: String,
        botName: String,
        transport: any AidenBotMemoryTransport,
        cacheScope: (instanceId: String, deviceId: String)? = nil,
        readSnapshotCache: AidenReadSnapshotCache = .shared
    ) {
        self.botID = botID
        self.botName = botName
        self.transport = transport
        self.cacheScope = cacheScope
        self.readSnapshotCache = readSnapshotCache
    }

    func rename(_ name: String) { botName = name }

    var countSummary: String? { memory.map(AidenBotMemoryCopy.count) }

    private func persistMemory(_ value: AidenBotMemory, expectedFence: UInt64?) {
        guard let cacheScope else { return }
        readSnapshotCache.enqueueSave(
            value,
            key: AidenReadSnapshotKey.botMemory(botId: botID),
            instanceId: cacheScope.instanceId,
            deviceId: cacheScope.deviceId,
            expectedFence: expectedFence
        )
    }

    private func publish() {
        let shown = edits.shown
        if memory != shown { memory = shown }
        if isLoading != reading.isLoading { isLoading = reading.isLoading }
        if loadError != reading.failure { loadError = reading.failure }
        let isSending = !edits.pending.isEmpty
        if isMutating != isSending { isMutating = isSending }
    }

    func load() async {
        let token = reading.begin()
        publish()
        let mark = edits.readMark
        let requestFence = cacheScope.map { readSnapshotCache.currentFence(for: $0.instanceId) }
        if edits.confirmed == nil, let cacheScope,
           let cached = await readSnapshotCache.load(
               AidenBotMemory.self,
               key: AidenReadSnapshotKey.botMemory(botId: botID),
               instanceId: cacheScope.instanceId,
               deviceId: cacheScope.deviceId
           ),
           edits.confirmed == nil, cached.payload.botId == botID {
            edits.adopt(cached.payload, readAt: mark)
            reading.adopt(())
            publish()
        }
        do {
            let loaded = try await transport.botMemory(botId: botID)
            guard loaded.botId == botID else {
                reading.cancel(token)
                publish()
                return
            }
            guard reading.finish(token, ()) else { return }
            // An edit answered since this read went out is newer than it.
            if edits.adopt(loaded, readAt: mark) { persistMemory(loaded, expectedFence: requestFence) }
        } catch where error is CancellationError || Task.isCancelled {
            reading.cancel(token)
        } catch {
            reading.fail(token, AidenBotMemoryCopy.couldNotLoad)
        }
        publish()
    }

    /// Saves from the edit sheet, which closes at once: a failure shows on the page.
    func saveInBackground(target: AidenBotMemoryTarget, entryId: String, text: String) {
        guard let edit = try? AidenBotMemoryEdit.replacing(target: target, entryId: entryId, text: text) else {
            errorMessage = AidenBotMemoryCopy.notSaved
            return
        }
        Task { if let failure = await apply(edit) { errorMessage = failure } }
    }

    /// Replaces one entry's text. Returns nil when it was saved, or the
    /// person-facing reason it was not (the view is refetched either way on
    /// failure, so a stale entry disappears or shows its newer text).
    func save(target: AidenBotMemoryTarget, entryId: String, text: String) async -> String? {
        let edit: AidenBotMemoryEdit
        do {
            edit = try .replacing(target: target, entryId: entryId, text: text)
        } catch {
            return AidenBotMemoryCopy.notSaved
        }
        return await apply(edit)
    }

    /// Deletes one entry right away.
    func delete(target: AidenBotMemoryTarget, entryId: String) async {
        guard let edit = try? AidenBotMemoryEdit.removing(target: target, entryId: entryId) else { return }
        if let failure = await apply(edit) { errorMessage = failure }
    }

    /// Erases both groups. Returns true when the Mac confirmed it.
    @discardableResult
    func erase() async -> Bool {
        if await apply(.clear) != nil {
            errorMessage = AidenBotMemoryCopy.notCleared
            return false
        }
        return true
    }

    /// Shows the edit at once, then sends it after the edits before it.
    private func apply(_ edit: AidenBotMemoryEdit) async -> String? {
        let id = edits.enqueue(AidenBotMemoryChange(edit: edit))
        publish()
        let previous = lane
        let job = Task { @MainActor () -> String? in
            _ = await previous?.value
            return await self.send(edit, id: id)
        }
        lane = job
        return await job.value
    }

    private func send(_ edit: AidenBotMemoryEdit, id: Int) async -> String? {
        let key: UUID
        if let retainedEdit, retainedEdit.edit == edit {
            key = retainedEdit.key
        } else {
            key = UUID()
            retainedEdit = (edit, key)
        }
        let requestFence = cacheScope.map { readSnapshotCache.currentFence(for: $0.instanceId) }
        do {
            let updated = try await aidenBotWithin(.seconds(12)) { [transport, botID] in
                try await transport.editBotMemory(
                    botId: botID,
                    request: AidenBotMemoryEditRequest(edit: edit),
                    idempotencyKey: key
                )
            }
            retainedEdit = nil
            if updated.botId == botID {
                if edits.succeed(id, with: updated) { persistMemory(updated, expectedFence: requestFence) }
            } else {
                edits.fail(id)
            }
            publish()
            return nil
        } catch {
            if !aidenBotSessionFailureIsAmbiguous(error) { retainedEdit = nil }
            let message = error is CancellationError
                ? AidenBotMemoryCopy.notSaved
                : message(for: AidenBotMemoryEditFailure(error), edit: edit)
            // It stays shown until the Mac's own view is in, so nothing flashes back.
            await load()
            edits.fail(id)
            publish()
            return message
        }
    }

    private func message(for failure: AidenBotMemoryEditFailure, edit: AidenBotMemoryEdit) -> String {
        switch failure {
        case .blocked:
            return AidenBotMemoryCopy.blocked
        case .entryNotFound:
            return AidenBotMemoryCopy.entryChanged
        case .overBudget:
            let target: AidenBotMemoryTarget = switch edit {
            case let .replace(target, _, _), let .remove(target, _): target
            case .clear: .user
            }
            return AidenBotMemoryCopy.overBudget(group: AidenBotMemoryCopy.groupTitle(target, botName: botName))
        case .other:
            return AidenBotMemoryCopy.notSaved
        }
    }
}

/// The SD-card symbol Memory uses everywhere.
enum AidenBotMemorySymbol {
    static let name = "sdcard"
}
