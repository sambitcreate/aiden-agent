import Foundation
import Observation

enum AidenBotFilesPresentation {
    /// A Bot has Files when its access includes at least one file location.
    static func hasFiles(botAccess: AidenBotAccessView, catalog: AidenBotCapabilityCatalog) -> Bool {
        if let custom = botAccess.custom {
            return !custom.fileScopeIds.isEmpty
        }
        return catalog.fileScopes.contains(where: \.available)
    }
}

/// Authority for one Files sheet: the Bot's access and catalog revisions it
/// was opened under. A revision change closes reads and writes.
struct AidenBotConversationFileGrant: Equatable {
    let context: AidenRemoteRequestContext
    let chatID: String
    let botID: String
    let botPolicyRevision: String
    let catalogRevision: String
    let allowsWrites: Bool
}

/// The Bot identity and access a Bot chat needs for its header, Profile,
/// Files, and image handling.
@MainActor
@Observable
final class AidenBotChatToolsModel {
    let chatID: String
    let botID: String
    /// The Bot's own machine, which these tools read and write. There is no
    /// "follow the selected machine" form.
    let machine: String
    private(set) var bot: AidenBotDetail?
    private(set) var catalog: AidenBotCapabilityCatalog?
    private(set) var isLoading = false
    private(set) var errorMessage: String?

    /// The pairing the computer's own answer came from.
    private var liveContext: AidenRemoteRequestContext?
    @ObservationIgnored private var machineState = AidenBotChatToolsMachine()
    private let cache: AidenBotCache

    init(chatID: String, botID: String, machine: String, cache: AidenBotCache = .shared) {
        self.chatID = chatID
        self.botID = botID
        self.machine = machine
        self.cache = cache
    }

    var hasFiles: Bool {
        guard let bot, let catalog, bot.health != .unavailable else { return false }
        return AidenBotFilesPresentation.hasFiles(botAccess: bot.access, catalog: catalog)
    }

    func fileGrant(
        coordinator: AidenRemoteCoordinator,
        hostAllowsMutations: Bool
    ) -> AidenBotConversationFileGrant? {
        guard hasFiles, let context = liveContext, let bot, let catalog else { return nil }
        return AidenBotConversationFileGrant(
            context: context,
            chatID: chatID,
            botID: botID,
            botPolicyRevision: bot.access.revision,
            catalogRevision: catalog.revision,
            allowsWrites: hostAllowsMutations
                && bot.health == .ready
                && coordinator.botConnectionState(on: machine) == .connected
                && coordinator.botInstallation(on: machine)?.canWriteBots == true
                && coordinator.holds(context)
        )
    }

    /// `fileGrant`, while these tools still read the selected machine. Once the
    /// default moves a Files sheet can't load, so there's nothing to offer until
    /// the tools are loaded again.
    func reachableFileGrant(
        coordinator: AidenRemoteCoordinator,
        hostAllowsMutations: Bool
    ) -> AidenBotConversationFileGrant? {
        guard let grant = fileGrant(coordinator: coordinator, hostAllowsMutations: hostAllowsMutations),
              coordinator.holds(grant.context) else { return nil }
        return grant
    }

    func load(coordinator: AidenRemoteCoordinator) async {
        for case .read(let token) in send(.asked) { await read(token, coordinator: coordinator) }
    }

    func refresh(coordinator: AidenRemoteCoordinator) async -> Bool {
        await load(coordinator: coordinator)
        return liveContext.map(coordinator.holds) ?? false
    }

    func resetForSessionChange() {
        send(.reset)
    }

    @discardableResult
    private func send(_ event: AidenBotChatToolsMachine.Event) -> [AidenBotChatToolsMachine.Effect] {
        let effects = machineState.handle(event)
        let shown = machineState.shown
        if bot != shown.bot { bot = shown.bot }
        if catalog != shown.catalog { catalog = shown.catalog }
        if liveContext != machineState.liveContext { liveContext = machineState.liveContext }
        if isLoading != machineState.isLoading { isLoading = machineState.isLoading }
        if errorMessage != machineState.failure { errorMessage = machineState.failure }
        return effects
    }

    private func read(_ token: AidenBotChatToolsMachine.Token, coordinator: AidenRemoteCoordinator) async {
        var capturedContext: AidenRemoteRequestContext?
        if let installation = coordinator.botInstallation(on: machine),
           let cached = await cache.load(instanceId: installation.id, deviceId: installation.deviceId),
           coordinator.botInstallation(on: machine)?.id == installation.id,
           coordinator.botInstallation(on: machine)?.deviceId == installation.deviceId {
            send(.savedCopy(token, .init(
                bot: cached.details.first(where: { $0.id == botID }),
                catalog: cached.catalog(forBotID: botID)
            )))
        }
        do {
            let context = try coordinator.botContext(on: machine)
            capturedContext = context
            let client = try coordinator.remoteClient(for: context)
            async let botRequest = client.bot(id: botID)
            async let catalogRequest = client.botCapabilityCatalog(botId: botID)
            let (loadedBot, loadedCatalog) = try await (botRequest, catalogRequest)
            guard machineState.isCurrent(token) else { return }
            guard coordinator.holds(context), loadedBot.id == botID else {
                throw AidenRemoteClientError.invalidResponse
            }
            let retained = await coordinator.withRetainedInstallationData(for: context) {
                let existing = await cache.load(
                    instanceId: context.instanceId,
                    deviceId: context.deviceId
                )
                var details = existing?.details ?? []
                details.removeAll { $0.id == loadedBot.id }
                details.append(loadedBot)
                _ = try? await cache.mergeAndStore(
                    AidenBotCacheSegments(details: details, catalogsByBotID: [botID: loadedCatalog]),
                    instanceId: context.instanceId,
                    deviceId: context.deviceId
                )
            }
            guard retained, coordinator.holds(context) else { throw CancellationError() }
            send(.loaded(token, loadedBot, loadedCatalog, context))
        } catch where aidenIsCancellation(error) {
            send(.stopped(token))
        } catch {
            if let context = capturedContext,
               await coordinator.handleCredentialRevocation(error, context: context) {
                send(.revoked(token))
                return
            }
            guard capturedContext.map(coordinator.holds) ?? true else {
                send(.stopped(token))
                return
            }
            send(.failed(token, error.localizedDescription))
        }
    }
}
