import Foundation
import Observation

/// A workspace's files: the tree, and the one file open from it. Each has its
/// own machine; what the person types is kept beside them.
@MainActor
@Observable
final class AidenWorkspaceFilesModel {
    static let staleFolderRecoveryMessage = "Files refreshed because that folder link is no longer current. Reopen the folder to continue."
    static let staleFileRecoveryMessage = "Files refreshed because that file link is no longer current. Reopen the file to continue."

    static func isStaleHandleError(_ error: Error) -> Bool {
        guard case let AidenRemoteClientError.server(_, body) = error else { return false }
        return body.code.rawValue == "handle_invalid" || body.code.rawValue == "handle_expired"
    }

    private(set) var index: AidenWorkspaceFileIndex?
    private(set) var folders: [String: AidenWorkspaceFolderPage] = [:]
    private(set) var isLoading = false
    private(set) var isOfflineIndex = false
    /// The folders that are open. Closing one keeps what was read in it.
    private(set) var expanded: Set<String> = []

    private(set) var document: AidenWorkspaceFileDocument?
    private(set) var isOfflineDocument = false
    private(set) var isSaving = false
    /// The open file changed on the computer, so a save needs a reload first.
    private(set) var isConflicted = false
    var draft = ""
    var errorMessage: String?

    var canLoadPage: Bool { !isOfflineIndex }
    var canEditDocument: Bool { !isOfflineDocument }
    var isEdited: Bool { document.map { $0.content != draft } ?? false }

    @ObservationIgnored private var tree = AidenWorkspaceTreeMachine()
    @ObservationIgnored private var shownTree = 0
    @ObservationIgnored private var file = AidenWorkspaceDocumentMachine()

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

    func isConnected(_ coordinator: AidenRemoteCoordinator) -> Bool {
        coordinator.hosts.connection(for: owner.instanceId)?.connectionState == .connected
    }

    /// The last try to reach the Mac failed, which a reconnect under way hasn't yet.
    func isOffline(_ coordinator: AidenRemoteCoordinator) -> Bool {
        if case .offline = coordinator.hosts.connection(for: owner.instanceId)?.connectionState { return true }
        return false
    }

    func setHapticsActive(_ active: Bool, coordinator: AidenRemoteCoordinator) {
        if active {
            coordinator.haptics.activate(scope: hapticScope)
        } else {
            coordinator.haptics.deactivate(scope: hapticScope)
        }
    }

    // MARK: The tree

    @discardableResult
    private func send(_ event: AidenWorkspaceTreeMachine.Event) -> [AidenWorkspaceTreeMachine.Effect] {
        let effects = tree.handle(event)
        if shownTree != tree.version {
            shownTree = tree.version
            index = tree.index
        }
        if folders != tree.state.folders { folders = tree.state.folders }
        if isLoading != tree.isReading { isLoading = tree.isReading }
        if isOfflineIndex != tree.isSavedCopy { isOfflineIndex = tree.isSavedCopy }
        for effect in effects {
            switch effect {
            case .closeAllFolders: expanded = []
            case .closeFolder(let folder): expanded.remove(folder)
            case .sayTreeIsFull:
                errorMessage = "The loaded tree reached 4,000 entries. Refresh Files to browse another folder."
            case .read, .readPage, .keep: break
            }
        }
        return effects
    }

    /// Saves the tree for the next visit, when an event changed it.
    private func keep(_ effects: [AidenWorkspaceTreeMachine.Effect]) async {
        for case .keep(let index) in effects {
            try? await cache.store(index: index, instanceId: owner.instanceId, workspaceId: workspace.id)
        }
    }

    func load(coordinator: AidenRemoteCoordinator) async {
        for case .read(let token) in send(.load) {
            errorMessage = nil
            await readTree(token, showsSavedCopyFirst: index == nil, coordinator: coordinator) { self.errorMessage = $0 }
        }
    }

    /// A handle from the tree stopped working, so the whole tree is read again.
    /// `isWanted` says whether the message is still about what the person did.
    private func recoverFromStaleHandle(
        message: String,
        coordinator: AidenRemoteCoordinator,
        isWanted: @escaping @MainActor () -> Bool = { true }
    ) async {
        guard coordinator.holds(owner) else { return }
        let effects = send(.discard)
        if isWanted() { errorMessage = message }
        for case .read(let token) in effects {
            await readTree(token, showsSavedCopyFirst: false, coordinator: coordinator) { failure in
                if isWanted() { self.errorMessage = failure }
            }
        }
    }

    private enum TreeAnswer: Sendable {
        case saved(AidenWorkspaceFileIndex?)
        case live(Result<AidenWorkspaceFileIndex, Error>)
    }

    private nonisolated static func liveTree(client: AidenRemoteClient, workspaceId: String) async -> Result<AidenWorkspaceFileIndex, Error> {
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

    /// The saved copy and the Mac are asked at once, so reading the disk never
    /// delays the network and a late saved copy never covers the live tree.
    private func readTree(
        _ token: Int,
        showsSavedCopyFirst: Bool,
        coordinator: AidenRemoteCoordinator,
        sayFailure: @MainActor (String) -> Void
    ) async {
        let instanceId = owner.instanceId
        let workspaceId = workspace.id
        let cache = cache
        var failure: String?
        if isConnected(coordinator) {
            do {
                let client = try coordinator.remoteClient(for: owner)
                var kept: [AidenWorkspaceTreeMachine.Effect]?
                var isCancelled = false
                await withTaskGroup(of: TreeAnswer.self) { group in
                    group.addTask { .live(await Self.liveTree(client: client, workspaceId: workspaceId)) }
                    if showsSavedCopyFirst {
                        group.addTask { .saved(await cache.load(instanceId: instanceId, workspaceId: workspaceId)?.index) }
                    }
                    for await answer in group {
                        switch answer {
                        case .saved(let index):
                            guard let index, !isCancelled, coordinator.holds(owner) else { continue }
                            send(.readSavedCopy(token, index))
                        case .live(.success(let index)):
                            group.cancelAll()
                            guard coordinator.holds(owner) else { continue }
                            kept = send(.readLive(token, index))
                        case .live(.failure(let error)):
                            if aidenIsCancellation(error) {
                                isCancelled = true
                                group.cancelAll()
                            } else {
                                failure = error.localizedDescription
                            }
                        }
                    }
                }
                if let kept { return await keep(kept) }
                guard !isCancelled, coordinator.holds(owner), tree.isCurrent(token) else {
                    send(.readCancelled(token))
                    return
                }
            } catch {
                guard !aidenIsCancellation(error), coordinator.holds(owner), tree.isCurrent(token) else {
                    send(.readCancelled(token))
                    return
                }
                failure = error.localizedDescription
            }
        }
        if let failure { sayFailure(failure) }
        if index == nil, let saved = await cache.load(instanceId: instanceId, workspaceId: workspaceId)?.index {
            guard coordinator.holds(owner) else {
                send(.readCancelled(token))
                return
            }
            send(.readSavedCopy(token, saved))
        }
        if index == nil, errorMessage == nil, tree.isCurrent(token) {
            sayFailure("Connect to Aiden Agent to load workspace files.")
        }
        send(.readFailed(token))
    }

    func toggle(_ entry: AidenWorkspaceFileEntry, coordinator: AidenRemoteCoordinator) async {
        let path = entry.displayPath
        if expanded.contains(path) { expanded.remove(path); return }
        expanded.insert(path)
        if folders[path]?.isLoaded != true, index?.directoryPath != nil, canLoadPage {
            await loadPage(directory: entry, coordinator: coordinator)
        }
    }

    func loadPage(directory: AidenWorkspaceFileEntry?, coordinator: AidenRemoteCoordinator) async {
        guard !isLoading, canLoadPage, index != nil, isConnected(coordinator) else { return }
        let folder = directory?.displayPath ?? ""
        for case .readPage(let token, let cursor) in send(.loadPage(folder: folder)) {
            do {
                let page = try await coordinator.remoteClient(for: owner).workspaceFilePage(
                    workspaceId: workspace.id, directoryId: directory?.id, cursor: cursor
                )
                guard coordinator.holds(owner) else {
                    send(.pageFailed(token, folder: folder))
                    return
                }
                await keep(send(.pageRead(token, folder: folder, page)))
            } catch {
                let isWanted = tree.isCurrent(token, folder: folder) && coordinator.holds(owner) && !aidenIsCancellation(error)
                send(.pageFailed(token, folder: folder))
                guard isWanted else { return }
                if Self.isStaleHandleError(error) {
                    await recoverFromStaleHandle(message: Self.staleFolderRecoveryMessage, coordinator: coordinator)
                } else {
                    errorMessage = error.localizedDescription
                }
            }
        }
    }

    // MARK: The open file

    @discardableResult
    private func send(_ event: AidenWorkspaceDocumentMachine.Event) -> [AidenWorkspaceDocumentMachine.Effect] {
        let effects = file.handle(event)
        if document != file.document { document = file.document }
        if isOfflineDocument != file.isSavedCopy { isOfflineDocument = file.isSavedCopy }
        if isSaving != file.isSaving { isSaving = file.isSaving }
        if isConflicted != (file.state.save == .conflicted) { isConflicted.toggle() }
        for effect in effects {
            switch effect {
            case .setDraft(let text): draft = text
            case .settleDraft(let sent, let saved): if draft == sent { draft = saved }
            case .read, .write, .showSaveFailure: break
            }
        }
        return effects
    }

    /// Shows a file this phone already has, without asking for a newer one.
    func showSavedCopy(_ document: AidenWorkspaceFileDocument) {
        for case .read(let token) in send(.open) {
            send(.readSavedCopy(token, document))
            send(.readEnded(token))
        }
    }

    func openLink(_ reference: String, coordinator: AidenRemoteCoordinator) async -> Bool {
        for case .read(let token) in send(.open) {
            defer { send(.readEnded(token)) }
            do {
                let value = try await coordinator.remoteClient(for: owner).workspaceLinkedFile(workspaceId: workspace.id, reference: reference)
                guard coordinator.holds(owner), file.isReading(token) else { return false }
                send(.readLive(token, value))
                try? await cache.store(document: value, instanceId: owner.instanceId, workspaceId: workspace.id)
                return true
            } catch {
                guard coordinator.holds(owner), file.isReading(token), !aidenIsCancellation(error) else { return false }
                if let saved = await cache.document(reference: reference, instanceId: owner.instanceId, workspaceId: workspace.id) {
                    guard coordinator.holds(owner), file.isReading(token) else { return false }
                    send(.readSavedCopy(token, saved))
                    return true
                }
                errorMessage = "This workspace file could not be opened. Browse Files to locate it."
            }
        }
        return false
    }

    /// True once a page of the file is there to show. A saved copy shows first
    /// and can't be edited until the live one arrives.
    @discardableResult
    func open(_ entry: AidenWorkspaceFileEntry, coordinator: AidenRemoteCoordinator) async -> Bool {
        guard entry.kind == .file else { return false }
        for case .read(let token) in send(.open) {
            errorMessage = nil
            let didOpen = await readFile(token, entry, coordinator: coordinator)
            send(.readEnded(token))
            return didOpen
        }
        return false
    }

    /// Trades the typed words for the computer's version, once that has come.
    func reloadDocument(coordinator: AidenRemoteCoordinator) async {
        guard let document else { return }
        for case .read(let token) in send(.open) {
            defer { send(.readEnded(token)) }
            do {
                let current = try await currentCopy(of: document, client: try coordinator.remoteClient(for: owner))
                guard coordinator.holds(owner), file.isReading(token) else { return }
                errorMessage = nil
                send(.readLive(token, current))
                await keep(send(.rebind(from: document.id, to: current.id)))
                try? await cache.store(document: current, instanceId: owner.instanceId, workspaceId: workspace.id)
            } catch {
                guard coordinator.holds(owner), file.isReading(token), !aidenIsCancellation(error) else { return }
                errorMessage = error.localizedDescription
            }
        }
    }

    /// Found by its path, since a file's handle stops working after ten
    /// minutes, and as soon as another editor on the Mac replaces the file.
    private func currentCopy(
        of document: AidenWorkspaceFileDocument, client: AidenRemoteClient
    ) async throws -> AidenWorkspaceFileDocument {
        let path = document.displayPath.addingPercentEncoding(withAllowedCharacters: .urlPathAllowed) ?? document.displayPath
        return try await client.workspaceLinkedFile(workspaceId: workspace.id, reference: "./\(path)")
    }

    private static func hasLostItsHandle(_ error: Error) -> Bool {
        if isStaleHandleError(error) { return true }
        guard case let AidenRemoteClientError.server(_, body) = error else { return false }
        return body.code.rawValue == "filesystem_identity_changed"
    }

    private struct ChangedOnComputer: Error {}

    /// Writes over the version that was opened and no other.
    private func write(
        _ content: String, over document: AidenWorkspaceFileDocument, client: AidenRemoteClient
    ) async throws -> AidenWorkspaceFileDocument {
        func write(to fileId: String) async throws -> AidenWorkspaceFileDocument {
            try await client.writeWorkspaceFile(
                workspaceId: workspace.id, fileId: fileId, displayPath: document.displayPath,
                content: content, expectedVersion: document.version
            )
        }
        do {
            return try await write(to: document.id)
        } catch where Self.hasLostItsHandle(error) {
            let current = try await currentCopy(of: document, client: client)
            guard current.version == document.version else { throw ChangedOnComputer() }
            // The same request is never sent twice.
            guard current.id != document.id else { throw error }
            return try await write(to: current.id)
        }
    }

    private enum FileAnswer: Sendable {
        case saved(AidenWorkspaceFileDocument?)
        case live(Result<AidenWorkspaceFileDocument, Error>)
    }

    private nonisolated static func savedFile(
        _ entry: AidenWorkspaceFileEntry, cache: AidenWorkspaceEnvironmentCache, instanceId: String, workspaceId: String
    ) async -> AidenWorkspaceFileDocument? {
        let documents = await cache.load(instanceId: instanceId, workspaceId: workspaceId)?.documents
        return documents?[entry.id] ?? documents?.values.first { $0.displayPath == entry.displayPath }
    }

    private func readFile(
        _ token: Int, _ entry: AidenWorkspaceFileEntry, coordinator: AidenRemoteCoordinator
    ) async -> Bool {
        let instanceId = owner.instanceId
        let workspaceId = workspace.id
        let cache = cache
        var failure: Error?
        var showsCopy = false
        if isConnected(coordinator) {
            do {
                let client = try coordinator.remoteClient(for: owner)
                var live: AidenWorkspaceFileDocument?
                await withTaskGroup(of: FileAnswer.self) { group in
                    group.addTask {
                        do {
                            return .live(.success(try await client.workspaceFile(workspaceId: workspaceId, fileId: entry.id)))
                        } catch {
                            return .live(.failure(error))
                        }
                    }
                    group.addTask {
                        .saved(await Self.savedFile(entry, cache: cache, instanceId: instanceId, workspaceId: workspaceId))
                    }
                    for await answer in group {
                        switch answer {
                        case .saved(let document):
                            guard let document, live == nil, coordinator.holds(owner), file.isReading(token) else { continue }
                            if let failure, aidenIsCancellation(failure) || Self.isStaleHandleError(failure) { continue }
                            send(.readSavedCopy(token, document))
                            showsCopy = true
                        case .live(.success(let document)):
                            live = document
                            group.cancelAll()
                        case .live(.failure(let error)):
                            failure = error
                            if aidenIsCancellation(error) || Self.isStaleHandleError(error) { group.cancelAll() }
                        }
                    }
                }
                if let live {
                    guard coordinator.holds(owner), file.isReading(token) else { return false }
                    send(.readLive(token, live))
                    try? await cache.store(document: live, instanceId: instanceId, workspaceId: workspaceId)
                    return true
                }
            } catch {
                failure = error
            }
            guard coordinator.holds(owner), file.isReading(token) else { return false }
            if let failure {
                if aidenIsCancellation(failure) { return false }
                if Self.isStaleHandleError(failure) {
                    await recoverFromStaleHandle(message: Self.staleFileRecoveryMessage, coordinator: coordinator) {
                        self.file.isReading(token)
                    }
                    return false
                }
                errorMessage = failure.localizedDescription
            }
            return showsCopy
        }
        if let saved = await Self.savedFile(entry, cache: cache, instanceId: instanceId, workspaceId: workspaceId) {
            guard coordinator.holds(owner), file.isReading(token) else { return false }
            send(.readSavedCopy(token, saved))
            return true
        }
        if file.isReading(token) { errorMessage = "Connect to Aiden Agent to open this file." }
        return false
    }

    func save(coordinator: AidenRemoteCoordinator) async -> Bool {
        guard isConnected(coordinator), canEditDocument, !isSaving, document != nil else { return false }
        for case .write(let token, let document) in send(.save(draft: draft)) {
            errorMessage = nil
            do {
                let saved = try await write(draft, over: document, client: try coordinator.remoteClient(for: owner))
                guard coordinator.holds(owner) else {
                    send(.saveFailed(token, .cancelled))
                    return false
                }
                let isStillOpen = !send(.saved(token, saved)).isEmpty
                // A save can give the file a new handle; the tree follows it.
                await keep(send(.rebind(from: document.id, to: saved.id)))
                try? await cache.store(document: saved, instanceId: owner.instanceId, workspaceId: workspace.id)
                if isStillOpen {
                    coordinator.haptics.play(
                        .success,
                        scope: hapticScope,
                        dedupeKey: "file-save:\(workspace.id):\(saved.id):\(saved.version)"
                    )
                }
                return true
            } catch {
                let isConflict = if case AidenRemoteClientError.server(_, let body) = error {
                    body.code.rawValue == "revision_conflict"
                } else {
                    error is ChangedOnComputer
                }
                let ending: AidenWorkspaceDocumentMachine.SaveFailure =
                    aidenIsCancellation(error) || !coordinator.holds(owner) ? .cancelled : isConflict ? .conflict : .refused
                for case .showSaveFailure(let failure) in send(.saveFailed(token, ending)) {
                    errorMessage = failure == .conflict
                        ? "This file changed on the paired computer. Reload it before saving again."
                        : error.localizedDescription
                    coordinator.haptics.play(failure == .conflict ? .warning : .error, scope: hapticScope)
                }
                return false
            }
        }
        return false
    }
}
