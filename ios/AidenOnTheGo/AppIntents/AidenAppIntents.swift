import AppIntents
import Foundation
import Observation

struct AidenIntentInstallationRecord: Codable, Equatable, Sendable {
    let id: String
    let name: String
}

struct AidenIntentWorkspaceRecord: Codable, Equatable, Sendable {
    let id: String
    let instanceId: String
    let name: String
    /// For the Chats entry: the hidden No workspace folders it stands for, so a link or Shortcut
    /// that remembers one of them still finds Chats on a Mac that isn't the active one.
    var groupedIDs: [String]? = nil

    /// The catalog id a remembered workspace id is listed under: a hidden folder maps to Chats.
    static func listedID(for workspaceID: String, in records: [AidenIntentWorkspaceRecord]) -> String {
        records.first { $0.groupedIDs?.contains(workspaceID) == true }?.id ?? workspaceID
    }
}

struct AidenIntentCatalogSnapshot: Codable, Equatable, Sendable {
    let installations: [AidenIntentInstallationRecord]
    let workspaces: [AidenIntentWorkspaceRecord]
    let activeInstallationId: String?
}

/// App-Group cache intentionally contains display names and stable IDs only.
/// The intent process never receives endpoints, credentials, pins, permissions, or paths.
struct AidenIntentCatalogStore: @unchecked Sendable {
    static let shared = AidenIntentCatalogStore()
    private static let key = "aiden.intent-catalog.v1"
    private let defaults: UserDefaults?

    init(defaults: UserDefaults? = nil) {
        if let defaults {
            self.defaults = defaults
        } else {
            let identifier = Bundle.main.object(forInfoDictionaryKey: "AidenAppGroupIdentifier") as? String
                ?? "group.sbtbiswas.AidenOnTheGo"
            self.defaults = UserDefaults(suiteName: identifier)
        }
    }

    func load() -> AidenIntentCatalogSnapshot {
        guard let data = defaults?.data(forKey: Self.key), data.count <= 1_048_576,
              let value = try? JSONDecoder().decode(AidenIntentCatalogSnapshot.self, from: data) else {
            return AidenIntentCatalogSnapshot(installations: [], workspaces: [], activeInstallationId: nil)
        }
        let installations = unique(value.installations.filter {
            Self.safeID($0.id) && Self.safeName($0.name)
        }, id: \.id)
        let installationIDs = Set(installations.map(\.id))
        let workspaces = uniqueWorkspaces(value.workspaces.filter {
            Self.safeID($0.id) && Self.safeID($0.instanceId)
                && Self.safeName($0.name) && installationIDs.contains($0.instanceId)
        })
        let active = value.activeInstallationId.flatMap { installationIDs.contains($0) ? $0 : nil }
        return AidenIntentCatalogSnapshot(
            installations: installations,
            workspaces: workspaces,
            activeInstallationId: active
        )
    }

    func update(
        installations: [AidenIntentInstallationRecord],
        activeInstallationId: String?,
        workspaces: [AidenIntentWorkspaceRecord],
        for instanceId: String?
    ) throws {
        let existing = load()
        let sanitizedInstallations = unique(installations.filter {
            Self.safeID($0.id) && Self.safeName($0.name)
        }, id: \.id)
        let installationIDs = Set(sanitizedInstallations.map(\.id))
        var retained = existing.workspaces.filter {
            installationIDs.contains($0.instanceId) && $0.instanceId != instanceId
        }
        retained.append(contentsOf: workspaces.filter {
            Self.safeID($0.id) && Self.safeID($0.instanceId)
                && Self.safeName($0.name) && installationIDs.contains($0.instanceId)
        })
        let snapshot = AidenIntentCatalogSnapshot(
            installations: sanitizedInstallations,
            workspaces: uniqueWorkspaces(retained),
            activeInstallationId: activeInstallationId.flatMap { installationIDs.contains($0) ? $0 : nil }
        )
        let data = try JSONEncoder().encode(snapshot)
        guard data.count <= 1_048_576 else { throw CocoaError(.fileWriteOutOfSpace) }
        defaults?.set(data, forKey: Self.key)
    }

    private func unique<Value>(_ values: [Value], id: KeyPath<Value, String>) -> [Value] {
        var seen = Set<String>()
        return values.filter { seen.insert($0[keyPath: id]).inserted }
    }

    private func uniqueWorkspaces(_ values: [AidenIntentWorkspaceRecord]) -> [AidenIntentWorkspaceRecord] {
        var seen = Set<String>()
        return values.filter { seen.insert("\($0.instanceId)\u{1F}\($0.id)").inserted }
    }

    private static func safeID(_ value: String) -> Bool {
        !value.isEmpty && value.count <= 160
            && value.unicodeScalars.allSatisfy { scalar in
                CharacterSet.alphanumerics.contains(scalar) || "._:-".unicodeScalars.contains(scalar)
            }
    }

    private static func safeName(_ value: String) -> Bool {
        !value.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && value.count <= 256
    }
}

struct AidenInstallationIntentEntity: AppEntity, Equatable {
    static let typeDisplayRepresentation = TypeDisplayRepresentation(name: "Aiden Installation")
    static let defaultQuery = AidenInstallationIntentQuery()

    let id: String
    let name: String

    var displayRepresentation: DisplayRepresentation { DisplayRepresentation(title: "\(name)") }
}

struct AidenInstallationIntentQuery: EntityQuery {
    func entities(for identifiers: [String]) async throws -> [AidenInstallationIntentEntity] {
        let wanted = Set(identifiers)
        return AidenIntentCatalogStore.shared.load().installations
            .filter { wanted.contains($0.id) }
            .map { AidenInstallationIntentEntity(id: $0.id, name: $0.name) }
    }

    func suggestedEntities() async throws -> [AidenInstallationIntentEntity] {
        AidenIntentCatalogStore.shared.load().installations
            .map { AidenInstallationIntentEntity(id: $0.id, name: $0.name) }
    }
}

struct AidenWorkspaceIntentEntity: AppEntity, Equatable {
    static let typeDisplayRepresentation = TypeDisplayRepresentation(name: "Aiden Workspace")
    static let defaultQuery = AidenWorkspaceIntentQuery()

    let workspaceId: String
    let instanceId: String
    let name: String

    var id: String { "\(instanceId)|\(workspaceId)" }

    var displayRepresentation: DisplayRepresentation { DisplayRepresentation(title: "\(name)") }
}

struct AidenWorkspaceIntentQuery: EntityQuery {
    func entities(for identifiers: [String]) async throws -> [AidenWorkspaceIntentEntity] {
        let wanted = Set(identifiers)
        return AidenIntentCatalogStore.shared.load().workspaces
            .map(Self.entity)
            .filter { wanted.contains($0.id) }
    }

    func suggestedEntities() async throws -> [AidenWorkspaceIntentEntity] {
        let snapshot = AidenIntentCatalogStore.shared.load()
        return snapshot.workspaces
            .filter { snapshot.activeInstallationId == nil || $0.instanceId == snapshot.activeInstallationId }
            .map(Self.entity)
    }

    private static func entity(_ value: AidenIntentWorkspaceRecord) -> AidenWorkspaceIntentEntity {
        AidenWorkspaceIntentEntity(workspaceId: value.id, instanceId: value.instanceId, name: value.name)
    }
}

/// Immediate capture action requested by an OS-authenticated foreground launch
/// (App Intent, Home Screen widget button, or Home Screen Quick Action).
/// Never constructed from a public URL and never persisted across launches.
enum AidenChatLaunchAction: Equatable, Sendable {
    case none
    case voice
    case camera
}

/// What a foreground launch asked for and hasn't got yet, and whether the chat
/// being created still holds the person's claim on the microphone and camera.
struct AidenForegroundClaim: Equatable, Sendable {
    typealias Action = AidenForegroundIntentRouter.Action

    /// Chats and a tab root replace each other: the last thing asked for wins.
    enum Waiting: Equatable, Sendable {
        case nothing
        case tab(AidenAppTab)
        case chats([Action])
    }

    /// At most one chat is created at a time. Once it is under way it is no
    /// longer waiting, and it is finished whatever else is asked for.
    enum Creation: Equatable, Sendable {
        case none
        case creating(Action, keepsCapture: Bool)
    }

    enum Event: Equatable, Sendable {
        case chatAsked(Action)
        case tabAsked(AidenAppTab)
        case tabTaken
        /// A link, or the view leaving.
        case discarded
        /// Out of time, or the machine is gone.
        case dropped(Set<UUID>)
        case creationReady(UUID)
        case creationEnded(UUID)
    }

    enum Effect: Equatable, Sendable {
        case create(Action)
    }

    private(set) var waiting: Waiting = .nothing
    private(set) var creation: Creation = .none

    var actions: [Action] {
        if case .chats(let actions) = waiting { return actions }
        return []
    }

    var tab: AidenAppTab? {
        if case .tab(let tab) = waiting { return tab }
        return nil
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch event {
        case .chatAsked(let action):
            waiting = .chats(actions + [action])
            return []
        case .tabAsked(let tab):
            waiting = .tab(tab)
            loseCapture()
            return []
        case .tabTaken:
            switch waiting {
            case .tab: waiting = .nothing
            case .nothing, .chats: break
            }
            return []
        case .discarded:
            waiting = .nothing
            loseCapture()
            return []
        case .dropped(let ids):
            keepWaiting { !ids.contains($0.id) }
            return []

        case .creationReady(let id):
            switch creation {
            case .none:
                guard let action = actions.first(where: { $0.id == id }) else { return [] }
                keepWaiting { $0.id != id }
                creation = .creating(action, keepsCapture: true)
                return [.create(action)]
            case .creating:
                AidenMachineTrace.refused(event, in: creation, by: Self.self)
                return []
            }
        case .creationEnded(let id):
            switch creation {
            case .creating(let action, _) where action.id == id: creation = .none
            case .none, .creating: break
            }
            return []
        }
    }

    private mutating func keepWaiting(where keeps: (Action) -> Bool) {
        guard case .chats(let actions) = waiting else { return }
        let kept = actions.filter(keeps)
        waiting = kept.isEmpty ? .nothing : .chats(kept)
    }

    private mutating func loseCapture() {
        if case .creating(let action, _) = creation { creation = .creating(action, keepsCapture: false) }
    }
}

/// In-process delivery survives a cold foreground launch before ContentView mounts.
/// An `Action` only comes from an OS-authenticated foreground entry point (App Intent,
/// widget button, or Home Screen Quick Action): nothing in a URL, App Group, saved state,
/// or notification can claim that provenance. A route only says where to go, and a
/// notification tap can queue one too.
@MainActor @Observable
final class AidenForegroundIntentRouter {
    struct Action: Equatable, Sendable {
        let id = UUID()
        let instanceID: String?
        let workspaceID: String?
        let launchAction: AidenChatLaunchAction
        let createdAt: Date

        var startsVoice: Bool { launchAction == .voice }
        var startsCamera: Bool { launchAction == .camera }
    }

    /// A place waiting for the shell. `launchAction` rides beside the route,
    /// because routes are saved between launches and this must never be. Queued,
    /// it's only a request: `takeRoutes` decides whether it still stands.
    struct QueuedRoute: Equatable {
        let route: AidenAppRoute
        let launchAction: AidenChatLaunchAction
        let requestedAt: Date

        var startsVoice: Bool { launchAction == .voice }
        var startsCamera: Bool { launchAction == .camera }
    }

    static let shared = AidenForegroundIntentRouter()
    private(set) var actions: [Action] = []
    /// Kept until the shell takes them, so a tap or an intent can arrive before
    /// it mounts.
    private(set) var routes: [QueuedRoute] = []
    /// A tab root asked for by a widget button or Home Screen Quick Action.
    private(set) var pendingTab: AidenAppTab?
    var pending: Action? { actions.first }

    @ObservationIgnored private var claim = AidenForegroundClaim()

    @discardableResult
    private func send(_ event: AidenForegroundClaim.Event) -> [AidenForegroundClaim.Effect] {
        let effects = claim.handle(event)
        if actions != claim.actions { actions = claim.actions }
        if pendingTab != claim.tab { pendingTab = claim.tab }
        return effects
    }

    func submit(instanceID: String?, workspaceID: String?, startsVoice: Bool, now: Date = Date()) {
        submit(
            instanceID: instanceID,
            workspaceID: workspaceID,
            launchAction: startsVoice ? .voice : .none,
            now: now
        )
    }

    func submit(
        instanceID: String?,
        workspaceID: String?,
        launchAction: AidenChatLaunchAction,
        now: Date = Date()
    ) {
        send(.chatAsked(Action(instanceID: instanceID, workspaceID: workspaceID, launchAction: launchAction, createdAt: now)))
    }

    /// A newer Home Screen request for a tab root supersedes waiting chat
    /// actions, and a chat already being created loses its capture launch.
    func submit(tab: AidenAppTab) {
        send(.tabAsked(tab))
    }

    func takePendingTab() -> AidenAppTab? {
        defer { send(.tabTaken) }
        return pendingTab
    }

    /// A Home Screen widget button or Quick Action. New chats go to the active
    /// machine the App Group catalog names, like the New Chat shortcut.
    func submit(
        homeAction: AidenHomeAction,
        catalogStore: AidenIntentCatalogStore = .shared,
        now: Date = Date()
    ) {
        let launchAction: AidenChatLaunchAction
        switch homeAction {
        case .newChat: launchAction = .none
        case .newChatCamera: launchAction = .camera
        case .newChatVoice: launchAction = .voice
        case .workspaces: return submit(tab: .workspaces)
        case .bots: return submit(tab: .bots)
        }
        submit(
            instanceID: catalogStore.load().activeInstallationId,
            workspaceID: nil,
            launchAction: launchAction,
            now: now
        )
    }

    /// For what ends an intent's claim on the foreground. Routes stay: they only
    /// say where to go, and a tap is still owed its screen.
    func discardActions() {
        send(.discarded)
    }

    func submit(route: AidenAppRoute, startsVoice: Bool = false, requestedAt: Date = Date()) {
        submit(
            route: route,
            launchAction: startsVoice ? .voice : .none,
            requestedAt: requestedAt
        )
    }

    func submit(
        route: AidenAppRoute,
        launchAction: AidenChatLaunchAction,
        requestedAt: Date = Date()
    ) {
        routes.append(QueuedRoute(route: route, launchAction: launchAction, requestedAt: requestedAt))
    }

    /// Empties the queue, so each route reaches exactly one shell. A route whose
    /// machine left or was revoked while it waited is dropped here. The microphone
    /// and camera only open in front of the person, within the minute of them
    /// asking; a route that misses either still opens its chat, silently.
    func takeRoutes(
        openableOn coordinator: AidenRemoteCoordinator,
        isForeground: @MainActor () -> Bool = { AidenRunAlertNotifier.currentAppState() == .active },
        now: Date = Date()
    ) -> [QueuedRoute] {
        defer { routes = [] }
        let isInFront = isForeground()
        return routes.filter { coordinator.canOpen($0.route) }.map { queued in
            QueuedRoute(
                route: queued.route,
                launchAction: (isInFront && Self.isFresh(queued.requestedAt, now: now)) ? queued.launchAction : .none,
                requestedAt: queued.requestedAt
            )
        }
    }

    /// Leaves nothing behind for a machine that's gone.
    func dropUnopenable(on coordinator: AidenRemoteCoordinator) {
        routes.removeAll { !coordinator.canOpen($0.route) }
        send(.dropped(Set(actions.filter { machine(for: $0, on: coordinator) == nil }.map(\.id))))
    }

    /// The way through the queue. Each chat is created on the
    /// intent's own machine, one at a time and in order, and leaves a route.
    /// The selection never moves. An intent whose machine is still connecting
    /// stays queued and holds up nobody else.
    func openWaitingChats(
        coordinator: AidenRemoteCoordinator,
        connect: @MainActor (String) -> Void = { _ in },
        isForeground: @MainActor () -> Bool = { AidenRunAlertNotifier.currentAppState() == .active },
        now: @MainActor () -> Date = { Date() }
    ) async {
        guard claim.creation == .none else { return }
        while isForeground(), let (action, connection) = nextReadyAction(on: coordinator, now: now()) {
            for case .create(let action) in send(.creationReady(action.id)) {
                await openChat(for: action, on: connection, coordinator: coordinator)
                send(.creationEnded(action.id))
            }
        }
        guard isForeground() else { return }
        // A machine that wakes with no change of network gives nothing else a
        // reason to try it.
        for action in actions {
            if let connection = machine(for: action, on: coordinator), connection.connectionState != .connected {
                connect(connection.instanceId)
            }
        }
    }

    /// How long until the next waiting intent runs out, so whoever's waiting
    /// can come back then. Nil with none waiting.
    func timeUntilNextExpiry(now: Date = Date()) -> TimeInterval? {
        actions.map { max(0, Self.lifetime - now.timeIntervalSince($0.createdAt)) }.min()
    }

    private func nextReadyAction(
        on coordinator: AidenRemoteCoordinator,
        now: Date
    ) -> (Action, AidenHostConnection)? {
        // Someone asked and is still here, so a chat that never comes needs saying.
        for action in actions where !Self.isFresh(action.createdAt, now: now) {
            if let name = machine(for: action, on: coordinator)?.installation.name {
                coordinator.presentedError = String(localized: "\(name) didn’t connect in time, so the chat wasn’t started.")
            }
        }
        send(.dropped(Set(actions.filter {
            !Self.isFresh($0.createdAt, now: now) || machine(for: $0, on: coordinator) == nil
        }.map(\.id))))
        for action in actions {
            if let connection = machine(for: action, on: coordinator), connection.connectionState == .connected {
                return (action, connection)
            }
        }
        return nil
    }

    /// Nil once the intent's machine has been forgotten or revoked.
    private func machine(for action: Action, on coordinator: AidenRemoteCoordinator) -> AidenHostConnection? {
        guard let instanceID = action.instanceID ?? coordinator.defaultInstanceId,
              let connection = coordinator.hosts.connection(for: instanceID),
              !connection.isRevoked else { return nil }
        return connection
    }

    private func openChat(
        for action: Action,
        on connection: AidenHostConnection,
        coordinator: AidenRemoteCoordinator
    ) async {
        guard connection.installation.hasNegotiatedAccess(to: .chatWrite),
              let owner = try? coordinator.ownerContext(for: connection.instanceId) else { return }
        guard let workspace = Self.workspace(for: action, on: connection, coordinator: coordinator) else {
            coordinator.presentedError = String(localized: "Open this installation and choose an available workspace before starting a chat.")
            return
        }
        do {
            let client = try coordinator.remoteClient(for: owner)
            let chat = try await client.createChat(workspaceId: workspace.id, noWorkspace: workspace.noWorkspace)
            guard coordinator.isLive(owner), !chat.isBotChat,
                  chat.workspaceId == workspace.id || workspace.noWorkspace else { return }
            // A No workspace chat can land in a fresh hidden workspace the phone hasn't listed yet.
            if !connection.workspaces.contains(where: { $0.id == chat.workspaceId }) {
                await refreshWorkspaces(of: connection, client: client, owner: owner, coordinator: coordinator)
                guard coordinator.isLive(owner) else { return }
                guard connection.workspaces.contains(where: { $0.id == chat.workspaceId }) else {
                    coordinator.presentedError = AidenNoWorkspace.startedButUnlistedMessage
                    return
                }
            }
            submit(
                route: .chat(AidenHostObjectID(instanceId: owner.instanceId, deviceId: owner.deviceId, objectId: chat.id)),
                // Something newer took the foreground while the chat was made:
                // it still opens, but never with the microphone or camera.
                launchAction: claim.creation == .creating(action, keepsCapture: true) ? action.launchAction : .none,
                requestedAt: action.createdAt
            )
        } catch where aidenIsCancellation(error) {
            return
        } catch {
            if await coordinator.handleCredentialRevocation(error, context: owner) { return }
            // A mutation is never retried after an uncertain result.
            if coordinator.isLive(owner) { coordinator.presentedError = error.localizedDescription }
        }
    }

    /// Reads the list of the machine that holds the chat, selected or not. The chat
    /// already exists, so a failed read leaves it to the caller to say so.
    private func refreshWorkspaces(
        of connection: AidenHostConnection,
        client: AidenRemoteClient,
        owner: AidenRemoteRequestContext,
        coordinator: AidenRemoteCoordinator
    ) async {
        do {
            let listed = try await client.workspaces()
            guard coordinator.isLive(owner) else { return }
            connection.applyWorkspaceSnapshot(listed)
        } catch {
            _ = await coordinator.handleCredentialRevocation(error, context: owner)
        }
    }

    /// The workspace the intent named, else the one last used on that machine,
    /// else its first. A chat's own hidden folder is listed under the Chats home.
    private static func workspace(
        for action: Action,
        on connection: AidenHostConnection,
        coordinator: AidenRemoteCoordinator
    ) -> AidenWorkspace? {
        let instanceID = connection.instanceId
        let archived = coordinator.workspaceArchiveStore.archivedWorkspaceIDs(for: instanceID)
        let available = AidenNoWorkspace.grouped(connection.workspaces).filter { !archived.contains($0.id) }
        let selected = (action.workspaceID ?? AidenProductNavigationStore.shared.selectedWorkspace(for: instanceID))
            .map { AidenNoWorkspace.groupID(for: $0, in: connection.workspaces) }
        return selected.flatMap { id in available.first { $0.id == id } }
            ?? (action.workspaceID == nil ? available.first : nil)
    }

    private static let lifetime: TimeInterval = 60

    private static func isFresh(_ requestedAt: Date, now: Date) -> Bool {
        (0..<lifetime).contains(now.timeIntervalSince(requestedAt))
    }
}

struct NewChatIntent: AppIntent {
    static let title: LocalizedStringResource = "New Chat"
    static let description = IntentDescription("Open Aiden On The Go on a new chat.")
    static var openAppWhenRun: Bool { true }

    @MainActor func perform() async throws -> some IntentResult {
        AidenForegroundIntentRouter.shared.submit(instanceID: AidenIntentCatalogStore.shared.load().activeInstallationId,
            workspaceID: nil, startsVoice: false)
        return .result()
    }
}

struct NewChatVoiceIntent: AppIntent {
    static let title: LocalizedStringResource = "New Chat with Voice"
    static let description = IntentDescription("Open a new Aiden chat and start your selected dictation mode.")
    static var openAppWhenRun: Bool { true }

    @MainActor func perform() async throws -> some IntentResult {
        AidenForegroundIntentRouter.shared.submit(instanceID: AidenIntentCatalogStore.shared.load().activeInstallationId,
            workspaceID: nil, startsVoice: true)
        return .result()
    }
}

struct NewChatInWorkspaceIntent: AppIntent {
    static let title: LocalizedStringResource = "New Chat in Workspace"
    static let description = IntentDescription("Open a new chat in a cached Aiden workspace.")
    static var openAppWhenRun: Bool { true }
    @Parameter(title: "Workspace") var workspace: AidenWorkspaceIntentEntity
    static var parameterSummary: some ParameterSummary { Summary("New chat in \(\.$workspace)") }

    @MainActor func perform() async throws -> some IntentResult {
        AidenForegroundIntentRouter.shared.submit(instanceID: workspace.instanceId, workspaceID: workspace.workspaceId,
            startsVoice: false)
        return .result()
    }
}

struct AidenShortcuts: AppShortcutsProvider {
    static var appShortcuts: [AppShortcut] {
        AppShortcut(
            intent: NewChatIntent(),
            phrases: ["New chat in \(.applicationName)", "Start a new \(.applicationName) chat"],
            shortTitle: "New Chat",
            systemImageName: "square.and.pencil"
        )
        AppShortcut(
            intent: NewChatVoiceIntent(),
            phrases: ["New voice chat in \(.applicationName)", "Start voice in \(.applicationName)"],
            shortTitle: "New Chat with Voice",
            systemImageName: "mic.badge.plus"
        )
        AppShortcut(
            intent: NewChatInWorkspaceIntent(),
            phrases: ["New \(.applicationName) chat in \(\.$workspace)"],
            shortTitle: "Chat in Workspace",
            systemImageName: "folder.badge.plus"
        )
    }
}
