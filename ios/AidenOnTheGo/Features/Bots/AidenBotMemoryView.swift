import Observation
import SwiftUI

/// The copy shared with desktop and Android for Profile → Memory.
enum AidenBotMemoryCopy {
    static let title = "Memory"
    static let aboutYou = "About you"
    static let forgetAll = "Forget all"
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
        "Its files may be damaged. Choose Forget all to start \(botName)’s memory fresh."
    }

    static func overBudget(group: String) -> String {
        "That would make “\(group)” too long. Shorten it, or delete something else first."
    }

    static func usage(used: Int, limit: Int, locale: Locale = .current) -> String {
        let format = IntegerFormatStyle<Int>.number.locale(locale)
        return "\(used.formatted(format)) of \(limit.formatted(format)) characters"
    }

    /// The quiet count on the Profile row.
    static func count(_ memory: AidenBotMemory) -> String {
        guard memory.readable else { return unreadableCount }
        switch memory.entryCount {
        case 0: return nothingYetCount
        case 1: return "1 thing"
        case let count: return "\(count) things"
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

/// Loads a Bot's memory and applies the person's edits. Each edit shows at
/// once and goes to the Mac in order (R15); a failed one refetches the view,
/// because the Mac's error bodies carry none, or, if that fails too, goes
/// back to what showed before it.
@MainActor
@Observable
final class AidenBotMemoryModel {
    let botID: String
    private(set) var botName: String
    private let transport: any AidenBotMemoryTransport

    private(set) var memory: AidenBotMemory?
    private(set) var isLoading = false
    /// Edits on their way to the Mac.
    private(set) var editsInFlight = 0
    var isMutating: Bool { editsInFlight > 0 }
    /// A load failure, shown in place of the page.
    private(set) var loadError: String?
    /// A failed delete or erase, shown as an alert on the page.
    var errorMessage: String?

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

    /// Returns true when the Mac's view replaced what showed.
    @discardableResult
    func load() async -> Bool {
        isLoading = true
        defer { isLoading = false }
        let requestFence = cacheScope.map { readSnapshotCache.currentFence(for: $0.instanceId) }
        if memory == nil, let cacheScope,
            let cached = await readSnapshotCache.load(
                AidenBotMemory.self,
                key: AidenReadSnapshotKey.botMemory(botId: botID),
                instanceId: cacheScope.instanceId,
                deviceId: cacheScope.deviceId
            ),
            memory == nil, cached.payload.botId == botID
        {
            memory = cached.payload
            loadError = nil
        }
        do {
            let loaded = try await transport.botMemory(botId: botID)
            guard loaded.botId == botID else { return false }
            memory = loaded
            loadError = nil
            persistMemory(loaded, expectedFence: requestFence)
            return true
        } catch is CancellationError {
            return false
        } catch {
            loadError = AidenBotMemoryCopy.couldNotLoad
            return false
        }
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
        let before = memory
        if let optimistic = memory?.applying(edit) { memory = optimistic }
        editsInFlight += 1
        defer { editsInFlight -= 1 }
        let previous = lane
        let job = Task { @MainActor () -> String? in
            _ = await previous?.value
            return await self.send(edit, restoring: before)
        }
        lane = job
        return await job.value
    }

    private func send(_ edit: AidenBotMemoryEdit, restoring before: AidenBotMemory?) async -> String? {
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
                memory = updated
                persistMemory(updated, expectedFence: requestFence)
            }
            return nil
        } catch {
            if !aidenBotSessionFailureIsAmbiguous(error) { retainedEdit = nil }
            let message =
                error is CancellationError
                ? AidenBotMemoryCopy.notSaved
                : message(for: AidenBotMemoryEditFailure(error), edit: edit)
            // The Mac's view is the truth; without it, what showed before the edit.
            if await !load() { memory = before }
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
            let target: AidenBotMemoryTarget =
                switch edit {
                case .replace(let target, _, _), .remove(let target, _): target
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

/// Profile's "Memory" row: the SD card, the title, and a quiet count.
struct AidenBotMemoryRow: View {
    let summary: String?

    @Environment(\.aidenPalette) private var palette

    var body: some View {
        HStack(spacing: 12) {
            Image(systemName: AidenBotMemorySymbol.name)
                .foregroundStyle(palette.secondary)
                .accessibilityHidden(true)
            Text(AidenBotMemoryCopy.title)
                .foregroundStyle(palette.foreground)
            Spacer()
            if let summary {
                Text(summary)
                    .font(.subheadline)
                    .foregroundStyle(palette.secondary)
            }
            Image(systemName: "chevron.right")
                .font(.footnote.weight(.semibold))
                .foregroundStyle(palette.secondary)
                .accessibilityHidden(true)
        }
        .padding(16)
        .background(palette.raised, in: RoundedRectangle(cornerRadius: 20, style: .continuous))
        .contentShape(Rectangle())
        .accessibilityElement(children: .combine)
    }
}
