import SwiftUI

/// A photo or file picked for a chat that doesn't exist yet, read and ready to
/// upload. It is held in memory on the phone until the chat can take it.
struct AidenNewChatFile: Identifiable, Equatable, Sendable {
    let id: UUID
    let upload: AidenAttachmentUpload
    let preview: UIImage?

    static func == (lhs: Self, rhs: Self) -> Bool { lhs.id == rhs.id }

    var isImage: Bool {
        switch upload {
        case .image: true
        case .text: false
        }
    }

    var name: String {
        switch upload {
        case .image(let name, _, _), .text(let name, _, _): name
        }
    }

    /// Its card in the composer, which draws uploaded files too.
    var card: AidenAttachmentReference {
        let (mimeType, size): (String, Int) = switch upload {
        case .image(_, let mimeType, let data): (mimeType, data.count)
        case .text(_, let mimeType, let text): (mimeType, text.utf8.count)
        }
        return AidenAttachmentReference(
            id: id.uuidString, name: name, mimeType: mimeType, kind: isImage ? .image : .text,
            size: size, expiresAt: .distantFuture
        )
    }

    /// What the new chat uploads. It has been read already.
    @MainActor
    var stageItem: AidenAttachmentStageItem {
        AidenAttachmentStageItem(
            id: id, kind: isImage ? .image : .file, displayName: name, initialPreview: preview
        ) { _, _ in upload }
    }
}

/// The photos and files waiting in a new-chat composer. Each is read as it is
/// picked, so one that can't be used says so before the message is sent.
@MainActor
@Observable
final class AidenNewChatFiles {
    /// As many as one message takes.
    static let limit = 10

    private(set) var ready: [AidenNewChatFile] = []
    private(set) var problem: String?
    let staging = AidenAttachmentStagingStore()

    @ObservationIgnored private var reading = AidenTaskSlot<UUID>()

    var isEmpty: Bool { ready.isEmpty && staging.isEmpty }
    var isReading: Bool { !staging.isEmpty }
    var room: Int { max(0, Self.limit - ready.count - staging.count) }
    var canAdd: Bool { room > 0 && !isReading }

    func add(_ items: [AidenAttachmentStageItem]) {
        guard canAdd, !items.isEmpty else { return }
        let accepted = Array(items.prefix(room))
        let leftOut = items.count - accepted.count
        problem = nil
        staging.beginBatch(accepted)
        let batch = UUID()
        reading.start(batch) { [weak self] in
            var failures = 0
            for item in accepted {
                guard let self, !Task.isCancelled else { return }
                guard !self.staging.isCancelled(item.id) else { continue }
                if await !self.read(item) { failures += 1 }
            }
            guard let self, self.reading.finish(batch) else { return }
            self.staging.finishBatch()
            self.problem = Self.problem(failures: failures, leftOut: leftOut)
        }
    }

    /// False when it can't be used. One the person took away isn't a failure.
    private func read(_ item: AidenAttachmentStageItem) async -> Bool {
        staging.setPhase(.preparing, for: item.id)
        let cancel = AidenStageCancelBox()
        let task = Task { @MainActor [weak self] in
            try await item.prepare(
                { cancel.attach(progress: $0) },
                { self?.staging.setPreview($0, for: item.id) }
            )
        }
        cancel.attach { task.cancel() }
        staging.registerActiveCancel(for: item.id, box: cancel)
        defer { staging.clearActiveCancel(for: item.id) }
        do {
            let upload = try await withTaskCancellationHandler {
                try await task.value
            } onCancel: {
                cancel.cancel()
            }
            guard !Task.isCancelled, !staging.isCancelled(item.id) else { return true }
            let file = AidenNewChatFile(
                id: item.id, upload: upload, preview: staging.item(for: item.id)?.previewImage
            )
            staging.removeStagingItem(id: item.id)
            hold([file], ahead: false)
            return true
        } catch {
            let wasTakenAway = staging.isCancelled(item.id) || aidenIsCancellation(error)
            staging.removeStagingItem(id: item.id)
            return wasTakenAway
        }
    }

    func remove(_ id: UUID) {
        problem = nil
        staging.cancelItem(id: id)
        staging.removePendingMetadata(for: id.uuidString)
        ready.removeAll { $0.id == id }
    }

    /// Hands the files to a message and empties the composer.
    func take() -> [AidenNewChatFile] {
        let taken = ready
        ready = []
        problem = nil
        staging.prunePendingMetadata(keeping: [])
        return taken
    }

    /// The message didn't go: its files return ahead of any picked since.
    func giveBack(_ files: [AidenNewChatFile]) {
        hold(files, ahead: true)
    }

    /// Says why what's here can't go yet, until the files or the message change.
    func say(_ problem: String?) { self.problem = problem }

    private func hold(_ files: [AidenNewChatFile], ahead: Bool) {
        for file in files {
            if let preview = file.preview { staging.rememberPreview(preview, for: file.id.uuidString) }
        }
        ready = ahead ? files + ready : ready + files
    }

    private static func problem(failures: Int, leftOut: Int) -> String? {
        if leftOut > 0 { return String(localized: "A message can carry \(limit) photos and files. The rest were left out.") }
        switch failures {
        case 0: return nil
        case 1: return String(localized: "One of those couldn’t be added. The others are ready to send.")
        default: return String(localized: "\(failures) of those couldn’t be added. The others are ready to send.")
        }
    }
}
