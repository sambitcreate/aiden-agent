import Foundation
import Observation

/// Finds what a chat route points at. It reads the route's own machine through
/// an owner context, so opening a chat never moves the selection.
@MainActor @Observable
final class AidenChatRouteModel {
    let id: AidenHostObjectID
    private(set) var state = AidenChatRouteMachine.Shown.loading
    @ObservationIgnored private let cache: AidenChatCache
    @ObservationIgnored private let receipt: AidenChat?
    @ObservationIgnored private var machine = AidenChatRouteMachine()
    @ObservationIgnored private var loading = AidenTaskSlot<UUID>()

    /// `receipt` is the chat as the machine just created it, when there is one.
    init(id: AidenHostObjectID, cache: AidenChatCache = .shared, receipt: AidenChat? = nil) {
        self.id = id
        self.cache = cache
        self.receipt = receipt
    }

    /// The load it starts is the model's, not the view's, so it isn't cancelled
    /// when SwiftUI reports the screen gone. A chat a link chose on a tab that
    /// wasn't showing appeared and disappeared in one update as the tab came
    /// forward, and never appeared again, so a view task's load was cancelled
    /// and the chat spun for good. Returns the load, for tests.
    @discardableResult
    func connectionChanged(coordinator: AidenRemoteCoordinator) -> Task<Void, Never>? {
        send(.connectionChanged(load: UUID()), coordinator: coordinator)
    }

    /// Tries a chat that couldn't load again. Returns the load, for tests.
    @discardableResult
    func appeared(coordinator: AidenRemoteCoordinator) -> Task<Void, Never>? {
        send(.appeared(load: UUID()), coordinator: coordinator)
    }

    /// The load this started, if it started one.
    private func send(
        _ event: AidenChatRouteMachine.Event, coordinator: AidenRemoteCoordinator
    ) -> Task<Void, Never>? {
        var started: Task<Void, Never>?
        for effect in machine.handle(event) {
            switch effect {
            case .load(let load):
                started = loading.start(load) { [weak self] in
                    guard let self else { return }
                    let found = await self.find(coordinator: coordinator)
                    self.loading.finish(load)
                    _ = self.send(.found(load, found), coordinator: coordinator)
                }
            }
        }
        if machine.shown != state { state = machine.shown }
        return started
    }

    /// Nil when there's nothing to say yet: the machine is still connecting, and
    /// the view loads again once it has.
    private func find(coordinator: AidenRemoteCoordinator) async -> AidenChatRouteMachine.Shown? {
        guard let owner = try? coordinator.ownerContext(for: id.instanceId), owner.deviceId == id.deviceId else {
            return .unavailable(String(localized: "This computer is no longer paired. Pair it again to open this chat."))
        }
        if let receipt {
            return await present(receipt, owner: owner, coordinator: coordinator)
        }
        // Saved transcript first: the chat opens at once and refreshes itself.
        if let saved = await cache.admittedChat(instanceId: id.instanceId, chatId: id.objectId) {
            return await present(
                await cache.presenting(saved, instanceId: id.instanceId), owner: owner, coordinator: coordinator
            )
        }
        do {
            let chat = try await coordinator.remoteClient(for: owner).chat(id: id.objectId)
            return await present(chat, owner: owner, coordinator: coordinator)
        } catch where Task.isCancelled || error is CancellationError {
            return nil
        } catch {
            // A request the machine's pin refused reports itself cancelled too
            // (URLError.cancelled). Nothing loads again after that, so it's said here.
            if await coordinator.handleCredentialRevocation(error, context: owner) {
                return .unavailable(String(localized: "This computer is no longer paired. Pair it again to open this chat."))
            }
            if coordinator.hosts.connection(for: id.instanceId)?.connectionState == .connecting { return nil }
            return .unavailable(error.localizedDescription)
        }
    }

    private func present(
        _ chat: AidenChat, owner: AidenRemoteRequestContext, coordinator: AidenRemoteCoordinator
    ) async -> AidenChatRouteMachine.Shown {
        let gone = AidenChatRouteMachine.Shown.unavailable(String(localized: "This chat is no longer available."))
        guard coordinator.isLive(owner), chat.id == id.objectId else { return gone }
        if let botId = chat.botId {
            let installation = coordinator.installationStore.installations.first { $0.id == id.instanceId }
            if let explanation = AidenBotsAvailability.resolve(installation).tabExplanation {
                return .unavailable(explanation)
            }
            return .botChat(AidenHostObjectID(instanceId: id.instanceId, deviceId: id.deviceId, objectId: botId))
        }
        if let refusal = await workspaceRefusal(of: chat, coordinator: coordinator) { return .unavailable(refusal) }
        return coordinator.isLive(owner) ? .ready(chat, owner: owner) : gone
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
