import Foundation
import Observation

/// The files of one Bot chat, and the one that is open.
@MainActor
@Observable
final class AidenBotConversationFilesModel {
    let grant: AidenBotConversationFileGrant
    private(set) var index: AidenWorkspaceFileIndex?
    private(set) var isLoading = false
    private(set) var document: AidenWorkspaceFileDocument?
    /// The words in the editor. Its own property, so a keystroke redraws only the editor.
    var draft: String {
        get { shownDraft }
        set { send(.edited(newValue)) }
    }
    private var shownDraft = ""
    private(set) var isSaving = false
    /// The file that is on its way to being open.
    private(set) var openingFileID: String?
    private(set) var notice: AidenBotFileDocumentMachine.Notice?
    @ObservationIgnored private var list = AidenReadPhase<AidenWorkspaceFileIndex>()
    @ObservationIgnored private var file = AidenBotFileDocumentMachine()

    var errorMessage: String? { notice?.message }
    /// The open file changed on its machine since it was read.
    var offersReload: Bool { notice?.offersReload == true }
    var isDirty: Bool { document.map { $0.content != shownDraft } ?? false }

    init(grant: AidenBotConversationFileGrant) { self.grant = grant }

    /// The machine the grant was made on: its own for an owner context.
    var machine: String? { AidenRemoteCoordinator.botMachine(of: grant.context) }

    func load(coordinator: AidenRemoteCoordinator) async {
        guard !list.isLoading, coordinator.holds(grant.context) else { return }
        send(.noticeDismissed)
        let token = list.begin()
        showList()
        defer { showList() }
        do {
            let client = try coordinator.remoteClient(for: grant.context)
            async let botRequest = client.bot(id: grant.botID)
            async let catalogRequest = client.botCapabilityCatalog(botId: grant.botID)
            async let filesRequest = client.botConversationFiles(chatId: grant.chatID)
            let (bot, catalog, files) = try await (botRequest, catalogRequest, filesRequest)
            guard coordinator.holds(grant.context),
                  bot.id == grant.botID,
                  bot.access.revision == grant.botPolicyRevision,
                  catalog.revision == grant.catalogRevision,
                  AidenBotFilesPresentation.hasFiles(botAccess: bot.access, catalog: catalog) else {
                throw AidenRemoteClientError.invalidResponse
            }
            list.finish(token, files)
        } catch where aidenIsCancellation(error) {
            list.cancel(token)
        } catch {
            list.cancel(token)
            if let notice = await notice(for: error, coordinator: coordinator) { send(.listFailed(notice)) }
        }
    }

    /// True when this is the file that opened.
    func open(_ entry: AidenWorkspaceFileEntry, coordinator: AidenRemoteCoordinator) async -> Bool {
        guard entry.kind == .file, coordinator.holds(grant.context) else { return false }
        return await run(send(.openAsked(fileID: entry.id)), coordinator: coordinator)
    }

    /// True when it reached the computer.
    func save(coordinator: AidenRemoteCoordinator) async -> Bool {
        guard grant.allowsWrites, coordinator.botConnectionState(on: machine) == .connected,
              coordinator.holds(grant.context) else { return false }
        return await run(send(.saveAsked), coordinator: coordinator)
    }

    func reloadDocument(coordinator: AidenRemoteCoordinator) async {
        guard let document, index?.entries.contains(where: { $0.id == document.id }) == true,
              coordinator.holds(grant.context) else { return }
        _ = await run(send(.reloadAsked), coordinator: coordinator)
    }

    func dismissNotice() { send(.noticeDismissed) }

    /// The editor closed, and what wasn't saved goes with it.
    func close() { send(.closed) }

    private func showList() {
        if index != list.value { index = list.value }
        if isLoading != list.isLoading { isLoading = list.isLoading }
    }

    @discardableResult
    private func send(_ event: AidenBotFileDocumentMachine.Event) -> [AidenBotFileDocumentMachine.Effect] {
        let effects = file.handle(event)
        let editing = file.editing
        if document != editing?.document { document = editing?.document }
        let draft = editing?.draft ?? ""
        if shownDraft != draft { shownDraft = draft }
        if isSaving != file.isSaving { isSaving = file.isSaving }
        if openingFileID != file.openingFileID { openingFileID = file.openingFileID }
        if notice != file.notice { notice = file.notice }
        return effects
    }

    /// True when the computer's answer was the one being waited for.
    private func run(_ effects: [AidenBotFileDocumentMachine.Effect], coordinator: AidenRemoteCoordinator) async -> Bool {
        var landed = false
        for effect in effects {
            switch effect {
            case .read(let token, let fileID):
                landed = await settle(token, coordinator: coordinator, requiresWrite: false) { client in
                    .read(token, try await client.botConversationFile(chatId: self.grant.chatID, fileId: fileID))
                }
            case .write(let token, let document, let content):
                landed = await settle(token, coordinator: coordinator, requiresWrite: true) { client in
                    .saved(token, try await client.writeBotConversationFile(
                        chatId: self.grant.chatID,
                        fileId: document.id,
                        content: content,
                        expectedVersion: document.version
                    ))
                }
            }
        }
        return landed
    }

    private func settle(
        _ token: AidenBotFileDocumentMachine.Token,
        coordinator: AidenRemoteCoordinator,
        requiresWrite: Bool,
        _ request: (AidenRemoteClient) async throws -> AidenBotFileDocumentMachine.Event
    ) async -> Bool {
        do {
            let client = try coordinator.remoteClient(for: grant.context)
            try await validateAccess(client: client, coordinator: coordinator, requiresWrite: requiresWrite)
            let answer = try await request(client)
            guard coordinator.holds(grant.context), file.state != .closed else {
                send(.stopped(token))
                return false
            }
            send(answer)
            return true
        } catch where aidenIsCancellation(error) {
            send(.stopped(token))
        } catch {
            if let notice = await notice(for: error, coordinator: coordinator) {
                send(.failed(token, notice))
            } else {
                send(.stopped(token))
            }
        }
        return false
    }

    private func validateAccess(
        client: AidenRemoteClient,
        coordinator: AidenRemoteCoordinator,
        requiresWrite: Bool
    ) async throws {
        async let botRequest = client.bot(id: grant.botID)
        async let catalogRequest = client.botCapabilityCatalog(botId: grant.botID)
        let (bot, catalog) = try await (botRequest, catalogRequest)
        guard coordinator.holds(grant.context),
              bot.id == grant.botID,
              bot.access.revision == grant.botPolicyRevision,
              catalog.revision == grant.catalogRevision,
              (!requiresWrite || bot.health == .ready),
              AidenBotFilesPresentation.hasFiles(botAccess: bot.access, catalog: catalog) else {
            throw AidenRemoteClientError.invalidResponse
        }
    }

    /// What to say about a failure; nil when the pairing ended, which takes the
    /// files with it, or is no longer the one these belong to.
    private func notice(
        for error: Error,
        coordinator: AidenRemoteCoordinator
    ) async -> AidenBotFileDocumentMachine.Notice? {
        if await coordinator.handleCredentialRevocation(error, context: grant.context) {
            list.clear()
            showList()
            send(.accessEnded)
            return nil
        }
        guard coordinator.holds(grant.context) else { return nil }
        if case AidenRemoteClientError.server(_, let body) = error,
           body.code.rawValue == "revision_conflict" {
            return .init(message: "This file changed on your computer. Reload it before saving again.", offersReload: true)
        }
        if error is AidenRemoteClientError {
            return .init(message: "Something changed on your computer. Go back to the chat and open Files again.")
        }
        return .init(message: error.localizedDescription)
    }
}
