import Foundation
import Observation

/// Finds what a chat route points at. It reads the route's own machine through
/// an owner context, so opening a chat never moves the selection.
@MainActor @Observable
final class AidenChatRouteModel {
    enum State {
        case loading
        case ready(AidenChat, owner: AidenRemoteRequestContext)
        /// A Bot's chat. Sending needs the Bot's own health check, so it belongs
        /// on a `.bot` route for this Bot.
        case botChat(AidenHostObjectID)
        case unavailable(String)
    }

    let id: AidenHostObjectID
    private(set) var state = State.loading
    @ObservationIgnored private let cache: AidenChatCache
    @ObservationIgnored private let receipt: AidenChat?
    @ObservationIgnored private var loading: Task<Void, Never>?
    /// Counts loads started, so only the newest one clears `isLoading`.
    @ObservationIgnored private var loadsStarted = 0
    /// A load is under way.
    @ObservationIgnored private(set) var isLoading = false

    /// `receipt` is the chat as the machine just created it, when there is one.
    init(id: AidenHostObjectID, cache: AidenChatCache = .shared, receipt: AidenChat? = nil) {
        self.id = id
        self.cache = cache
        self.receipt = receipt
    }

    /// Loads again, in place of any load under way: the screen appeared, or
    /// its machine's connection changed. The load is the model's, not the
    /// view's, so it isn't cancelled when SwiftUI reports the screen gone. A
    /// chat a link chose on a tab that wasn't showing appeared and disappeared
    /// in one update as the tab came forward, and never appeared again, so a
    /// view task's load was cancelled and the chat spun for good. Returns
    /// the load, for tests.
    @discardableResult
    func startLoading(coordinator: AidenRemoteCoordinator) -> Task<Void, Never> {
        loading?.cancel()
        loadsStarted += 1
        let started = loadsStarted
        isLoading = true
        let load = Task<Void, Never> { [weak self] in
            await self?.load(coordinator: coordinator)
            guard let self, self.loadsStarted == started else { return }
            self.isLoading = false
        }
        loading = load
        return load
    }

    /// Loads again only when the chat isn't open and no load is under way: the
    /// screen appeared. The first appearance comes right after the connection
    /// handler started the first load, and replacing that load would ask the
    /// machine for the chat twice. Returns the load it started, for tests.
    @discardableResult
    func loadIfIdle(coordinator: AidenRemoteCoordinator) -> Task<Void, Never>? {
        if case .ready = state { return nil }
        guard !isLoading else { return nil }
        return startLoading(coordinator: coordinator)
    }

    func load(coordinator: AidenRemoteCoordinator) async {
        if case .ready = state { return }
        guard let owner = try? coordinator.ownerContext(for: id.instanceId), owner.deviceId == id.deviceId else {
            settle(.unavailable(String(localized: "This computer is no longer paired. Pair it again to open this chat.")))
            return
        }
        if let receipt {
            await present(receipt, owner: owner, coordinator: coordinator)
            return
        }
        // Saved transcript first: the chat opens at once and refreshes itself.
        if let saved = await cache.admittedChat(instanceId: id.instanceId, chatId: id.objectId) {
            await present(await cache.presenting(saved, instanceId: id.instanceId), owner: owner, coordinator: coordinator)
            return
        }
        do {
            let chat = try await coordinator.remoteClient(for: owner).chat(id: id.objectId)
            await present(chat, owner: owner, coordinator: coordinator)
        } catch where Task.isCancelled || error is CancellationError {
            // A newer load is under way. A request the machine's pin refused
            // also reports itself cancelled (URLError.cancelled), but nothing
            // loads again after that, so it says so below.
            return
        } catch {
            if await coordinator.handleCredentialRevocation(error, context: owner) {
                settle(.unavailable(String(localized: "This computer is no longer paired. Pair it again to open this chat.")))
                return
            }
            // The view loads again once the machine settles.
            if coordinator.hosts.connection(for: id.instanceId)?.connectionState == .connecting { return }
            settle(.unavailable(error.localizedDescription))
        }
    }

    /// A replaced load says nothing: the newer one decides.
    private func settle(_ next: State) {
        if !Task.isCancelled { state = next }
    }

    private func present(_ chat: AidenChat, owner: AidenRemoteRequestContext, coordinator: AidenRemoteCoordinator) async {
        guard coordinator.isLive(owner), chat.id == id.objectId else {
            settle(.unavailable(String(localized: "This chat is no longer available.")))
            return
        }
        if let botId = chat.botId {
            let installation = coordinator.installationStore.installations.first { $0.id == id.instanceId }
            if let explanation = AidenBotsAvailability.resolve(installation).tabExplanation {
                settle(.unavailable(explanation))
            } else {
                settle(.botChat(AidenHostObjectID(instanceId: id.instanceId, deviceId: id.deviceId, objectId: botId)))
            }
            return
        } else if let refusal = await workspaceRefusal(of: chat, coordinator: coordinator) {
            settle(.unavailable(refusal))
            return
        }
        settle(
            coordinator.isLive(owner)
                ? .ready(chat, owner: owner)
                : .unavailable(String(localized: "This chat is no longer available."))
        )
    }

    /// Why this chat's workspace rules it out. Only a machine that's answering
    /// can say a workspace is gone, so a saved chat stays readable while it's away.
    private func workspaceRefusal(of chat: AidenChat, coordinator: AidenRemoteCoordinator) async -> String? {
        if coordinator.workspaceArchiveStore.isArchived(workspaceID: chat.workspaceId, instanceID: id.instanceId) {
            return String(localized: "That chat belongs to a workspace archived on this device. Unarchive it from Workspaces to open the chat.")
        }
        guard let connection = coordinator.hosts.connection(for: id.instanceId),
              connection.connectionState == .connected else { return nil }
        func isListed() -> Bool { connection.workspaces.contains { $0.id == chat.workspaceId } }
        guard !isListed() else { return nil }
        // A chat started without a workspace can sit in a hidden folder made
        // after the phone last read the machine's workspaces.
        do {
            try await connection.refreshWorkspacesForPoll()
        } catch {
            return nil
        }
        return isListed() ? nil : String(localized: "The chat's workspace is no longer available.")
    }
}
