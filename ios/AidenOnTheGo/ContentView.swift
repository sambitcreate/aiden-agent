import SwiftUI

/// Consent is single-use and belongs to one frozen pairing/workspace, never to a URL flag.
@MainActor @Observable
final class AidenNewChatLinkConsent {
    struct Target: Equatable, Identifiable {
        let id = UUID()
        let instanceID: String
        let deviceID: String
        let pairedAt: Date
        let installationName: String
        let workspaceID: String
        let workspaceName: String
        let origin: AidenRemoteRequestContext?
        let startsVoice: Bool
        let createdAt: Date
    }
    private(set) var pending: Target?
    private(set) var active: Target?

    @discardableResult func propose(_ target: Target) -> Bool {
        guard pending == nil, active == nil else { return false }
        pending = target
        return true
    }

    func invalidate() { pending = nil; active = nil }

    func perform<Result>(id: UUID, now: Date = Date(), isValid: () -> Bool,
                         operation: (Target) async throws -> Result?) async rethrows -> Result? {
        guard let target = pending, target.id == id, active == nil,
              (0..<60).contains(now.timeIntervalSince(target.createdAt)), isValid() else {
            if pending?.id == id { pending = nil }
            return nil
        }
        pending = nil
        active = target
        defer { if active?.id == id { active = nil } }
        let result = try await operation(target)
        guard active?.id == id, !Task.isCancelled else { return nil }
        return result
    }
}

/// One navigation request can wait for a connection, without granting mutation authority.
@MainActor @Observable
final class AidenExternalNewChatQueue {
    struct Entry: Equatable {
        let request: AidenNavigationRequest
        let origin: AidenRemoteRequestContext?
        let instanceID: String
        let deviceID: String
        let pairedAt: Date
    }
    private(set) var waiting: Entry?
    func receive(_ entry: Entry) { waiting = entry }
    func invalidate() { waiting = nil }
    func takeIfReady(_ ready: Bool, isValid: (Entry) -> Bool) -> Entry? {
        guard let entry = waiting else { return nil }
        guard isValid(entry) else { waiting = nil; return nil }
        guard ready else { return nil }
        waiting = nil
        return entry
    }
}

/// Links. Each one goes to the machine it names and leaves the selection where
/// it is, so whatever is open on the selected machine stays open.
extension AidenRemoteCoordinator {
    /// False, with the reason on screen, for a machine that can't answer a link:
    /// one that isn't paired, or that has revoked this phone.
    func acceptLink(_ request: AidenNavigationRequest) -> Bool {
        let instanceId = request.instanceId ?? defaultInstanceId
        guard installationStore.installations.contains(where: { $0.id == instanceId }),
              let instanceId,
              hosts.connection(for: instanceId)?.isRevoked != true else {
            presentedError = noLongerPairedMessage(for: instanceId)
            return false
        }
        return true
    }

    /// Nothing on screen says which machine a link was for, so the message names
    /// it as the Inbox does, suffix included when two machines share a name, or
    /// says "That computer" when the phone doesn't know it.
    func noLongerPairedMessage(for instanceId: String?) -> String {
        let labels = AidenMachineLabel.labels(connections: hosts.ordered, preferences: machinePreferences)
        guard let name = instanceId.flatMap({ labels[$0]?.name }) else {
            return String(localized: "That computer is no longer paired. Pair it again to continue.")
        }
        return String(localized: "\(name) is no longer paired. Pair it again to continue.")
    }

    /// Whether a link for this machine can go ahead: that machine is connected.
    /// A link that names none asks the selected one.
    func isConnected(forLink instanceID: String?) -> Bool {
        guard let instanceID else { return connectionState == .connected }
        return hosts.connection(for: instanceID)?.connectionState == .connected
    }

    /// What a new-chat prompt offers for this request, or nil with the reason on
    /// screen. Nothing is created until the person agrees to the result.
    func newChatTarget(
        for request: AidenNavigationRequest,
        startsVoice: Bool
    ) -> AidenNewChatLinkConsent.Target? {
        guard let instanceID = request.instanceId ?? defaultInstanceId,
              isConnected(forLink: instanceID),
              let installation = installationStore.installations.first(where: { $0.id == instanceID }) else {
            presentedError = String(localized: "Connect to Aiden Agent before opening this link.")
            return nil
        }
        let archived = workspaceArchiveStore.archivedWorkspaceIDs(for: instanceID)
        let candidates: [AidenIntentWorkspaceRecord]
        // Nil sends the link to the saved catalog.
        let listed = hosts.connection(for: instanceID)?.workspaces
        if let listed {
            candidates = AidenNoWorkspace.grouped(listed).map {
                .init(id: $0.id, instanceId: instanceID, name: $0.name)
            }
        } else {
            candidates = AidenIntentCatalogStore.shared.load().workspaces.filter { $0.instanceId == instanceID }
        }
        let available = candidates.filter { !archived.contains($0.id) }
        // A chat's own hidden folder is listed under the Chats home, so match against that: the
        // machine's workspaces say which ids are hidden, the catalog says so for the others.
        let selected = (request.workspaceId ?? AidenProductNavigationStore.shared.selectedWorkspace(for: instanceID))
            .map { id in
                listed.map { AidenNoWorkspace.groupID(for: id, in: $0) }
                    ?? AidenIntentWorkspaceRecord.listedID(for: id, in: candidates)
            }
        guard let workspace = selected.flatMap({ id in available.first { $0.id == id } })
                ?? (request.workspaceId == nil ? available.first : nil) else {
            presentedError = String(localized: "Open this installation and choose an available workspace before starting a chat.")
            return nil
        }
        return AidenNewChatLinkConsent.Target(instanceID: instanceID, deviceID: installation.deviceId,
            pairedAt: installation.createdAt, installationName: installation.name, workspaceID: workspace.id,
            workspaceName: workspace.name, origin: try? requestContext(), startsVoice: startsVoice, createdAt: Date())
    }

    /// Makes the chat someone agreed to, on the pairing they agreed to, and says
    /// where it is. Nil when what they agreed to no longer holds.
    func createChat(
        agreedTo target: AidenNewChatLinkConsent.Target,
        isForeground: @MainActor () -> Bool = { true }
    ) async throws -> AidenNavigationRequest? {
        guard installationStore.installations.contains(where: {
                  $0.id == target.instanceID && $0.deviceId == target.deviceID && $0.createdAt == target.pairedAt
              }),
              let connection = hosts.connection(for: target.instanceID),
              connection.connectionState == .connected,
              let workspace = connection.workspaces.first(where: { $0.id == target.workspaceID }),
              !workspaceArchiveStore.isArchived(workspaceID: target.workspaceID, instanceID: target.instanceID),
              connection.installation.hasNegotiatedAccess(to: .chatWrite),
              let owner = try? ownerContext(for: target.instanceID) else { return nil }
        do {
            // A chat started under Chats can land in a fresh hidden workspace of its own.
            let chat = try await remoteClient(for: owner)
                .createChat(workspaceId: target.workspaceID, noWorkspace: workspace.noWorkspace)
            guard isLive(owner), isForeground(), !chat.isBotChat,
                  chat.workspaceId == target.workspaceID || workspace.noWorkspace else { return nil }
            if !connection.workspaces.contains(where: { $0.id == chat.workspaceId }) {
                try? await connection.refreshWorkspacesForPoll()
                guard isLive(owner), isForeground() else { return nil }
                guard connection.workspaces.contains(where: { $0.id == chat.workspaceId }) else {
                    presentedError = AidenNoWorkspace.startedButUnlistedMessage
                    return nil
                }
            }
            return AidenNavigationRequest(destination: .chat(chat.id), instanceId: target.instanceID,
                workspaceId: nil, startsVoice: target.startsVoice)
        } catch {
            _ = await handleCredentialRevocation(error, context: owner)
            throw error
        }
    }
}

/// One external "new chat" link from receipt through waiting for its machine,
/// asking for single-use consent, and creating the chat. Only its own machine's
/// disconnect invalidates a pending consent prompt, and an expired prompt tells
/// the person instead of silently dropping the tap.
struct AidenNewChatLinkMachine: Equatable, Sendable {
    static let consentLifetime: TimeInterval = 60

    enum State: Equatable, Sendable {
        case idle
        case waiting(AidenExternalNewChatQueue.Entry)
        case asking(AidenNewChatLinkConsent.Target)
        case creating(AidenNewChatLinkConsent.Target)
    }

    enum Event: Equatable, Sendable {
        case received(AidenExternalNewChatQueue.Entry)
        case becameReady(target: AidenNewChatLinkConsent.Target)
        case targetUnavailable
        case confirmed(id: UUID, now: Date, isValid: Bool)
        case cancelled(id: UUID)
        case finished(id: UUID, route: AidenNavigationRequest?, error: String?)
        case machineDisconnected(instanceID: String)
        case needsPairing
        case invalidated
    }

    enum Effect: Equatable, Sendable {
        case createChat(AidenNewChatLinkConsent.Target)
        case open(AidenNavigationRequest)
        case reportExpired
        case reportError(String)
    }

    private(set) var state: State = .idle
    private var lastRequest: AidenNavigationRequest?

    var waitingEntry: AidenExternalNewChatQueue.Entry? {
        if case .waiting(let entry) = state { return entry }
        return nil
    }

    var askingTarget: AidenNewChatLinkConsent.Target? {
        if case .asking(let target) = state { return target }
        return nil
    }

    var activeTarget: AidenNewChatLinkConsent.Target? {
        if case .creating(let target) = state { return target }
        return nil
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (state, event) {
        case (_, .received(let entry)):
            if state != .idle, entry.request == lastRequest { return [] }
            lastRequest = entry.request
            state = .waiting(entry)
            return []

        case (.waiting, .becameReady(let target)):
            state = .asking(target)
            return []
        case (.idle, .becameReady), (.asking, .becameReady), (.creating, .becameReady):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []

        case (.waiting, .targetUnavailable):
            state = .idle
            return []
        case (.idle, .targetUnavailable), (.asking, .targetUnavailable), (.creating, .targetUnavailable):
            return []

        case (.asking(let target), .confirmed(let id, let now, let isValid)):
            guard target.id == id else { return [] }
            guard (0..<Self.consentLifetime).contains(now.timeIntervalSince(target.createdAt)) else {
                state = .idle
                return [.reportExpired]
            }
            guard isValid else {
                state = .idle
                return []
            }
            state = .creating(target)
            return [.createChat(target)]
        case (.idle, .confirmed), (.waiting, .confirmed), (.creating, .confirmed):
            return []

        case (.asking(let target), .cancelled(let id)):
            if target.id == id { state = .idle }
            return []
        case (.idle, .cancelled), (.waiting, .cancelled), (.creating, .cancelled):
            return []

        case (.creating(let target), .finished(let id, let route, let error)):
            guard target.id == id else { return [] }
            state = .idle
            if let route { return [.open(route)] }
            if let error { return [.reportError(error)] }
            return []
        case (.idle, .finished), (.waiting, .finished), (.asking, .finished):
            return []

        case (.asking(let target), .machineDisconnected(let instanceID)):
            if target.instanceID == instanceID { state = .idle }
            return []
        case (.idle, .machineDisconnected), (.waiting, .machineDisconnected), (.creating, .machineDisconnected):
            return []

        case (.waiting, .needsPairing), (.asking, .needsPairing):
            state = .idle
            return []
        case (.idle, .needsPairing), (.creating, .needsPairing):
            return []

        case (_, .invalidated):
            lastRequest = nil
            state = .idle
            return []
        }
    }
}

struct ContentView: View {
    @Bindable var coordinator: AidenRemoteCoordinator
    var inboxStore: AidenUnifiedInboxStore
    @Environment(\.scenePhase) private var scenePhase
    @State private var newChatLink = AidenNewChatLinkMachine()
    @State private var foregroundIntents = AidenForegroundIntentRouter.shared
    @State private var showsNewChatConsent = false
    @State private var navigationRequest: AidenNavigationRequest?
    /// A place in the shell to show, asked for from outside it.
    @State private var shellRoute: AidenAppRoute?
    /// A tab root asked for by a Home Screen widget button or Quick Action.
    @State private var shellTab: AidenAppTab?
    @State private var sceneRefresh = AidenSceneForegroundRefreshMachine(refreshOnFirstActivation: true)
    @State private var connectScheduler: AidenHostConnectScheduler?
    /// The pairing flow, opened from the recovery banner's Pair again.
    @State private var showsPairAgain = false
    /// The page showing has its own line for a computer that's out of reach.
    @State private var pageSaysOutOfReach = false

    @ViewBuilder
    private var connectionRecovery: some View {
        if case .offline = coordinator.connectionState, let issue = coordinator.connectionIssue,
           !(issue.isOutOfReach && pageSaysOutOfReach) {
            // The Machines page reports each machine's own state, and makes
            // another the default or pairs a new one. Pair again opens the
            // pairing flow itself, as Machines' Add does.
            AidenConnectionRecoveryView(
                coordinator: coordinator,
                issue: issue,
                switchConnection: { shellRoute = .machines },
                pairAgain: { showsPairAgain = true }
            )
        }
    }

    private var connectedMachines: [String] {
        coordinator.hosts.ordered.filter { $0.connectionState == .connected }.map(\.instanceId)
    }

    var body: some View {
        // Above the shell, not an inset on it: an inset leaves the
        // navigation bars behind the banner, Back included.
        VStack(spacing: 0) {
            connectionRecovery
            AidenAppShellView(
                coordinator: coordinator,
                inboxStore: inboxStore,
                navigationRequest: $navigationRequest,
                routeRequest: $shellRoute,
                tabRequest: $shellTab,
                onPageSaysOutOfReach: { pageSaysOutOfReach = $0 }
            )
        }
        .fullScreenCover(isPresented: $showsPairAgain) {
            AidenPairingView(
                coordinator: coordinator,
                onClose: { showsPairAgain = false },
                onPaired: { showsPairAgain = false }
            )
        }
        .task { await coordinator.start() }
        .task {
            guard connectScheduler == nil else { return }
            let scheduler = AidenHostConnectScheduler(
                registry: coordinator.hosts,
                pathChanges: AidenNetworkPathMonitor.shared.pathChanges(),
                interfaceSwitches: AidenNetworkPathMonitor.shared.interfaceSwitches()
            )
            connectScheduler = scheduler
            inboxStore.connectScheduler = scheduler
            if scenePhase == .active { inboxStore.start() }
            await scheduler.foregrounded()
        }
        #if DEBUG
        // `-AidenDemoLiveVisual` opens its chat itself, for screenshots without taps.
        .task {
            guard AidenDemoLiveVisual.isRequested else { return }
            try? await Task.sleep(for: .seconds(1.5))
            guard !Task.isCancelled else { return }
            open(AidenDemoLiveVisual.navigationRequest)
        }
        #endif
        .onOpenURL { url in
            foregroundIntents.discardActions()
            guard let request = AidenDeepLink.request(from: url) else {
                coordinator.presentedError = String(localized: "That Aiden link is invalid or no longer supported.")
                return
            }
            if request.destination == .newChat {
                receiveExternalNewChat(request)
            } else {
                runNewChatLink(.invalidated)
                open(request)
            }
        }
        .alert("Create a new chat?", isPresented: $showsNewChatConsent, presenting: newChatLink.askingTarget) { target in
            Button("Create Chat") {
                let valid = scenePhase == .active
                    && target.origin.map(coordinator.isCurrent) == true
                    && retainedNewChatTarget(target)
                runNewChatLink(.confirmed(id: target.id, now: Date(), isValid: valid))
            }
            Button("Cancel", role: .cancel) { runNewChatLink(.cancelled(id: target.id)) }
        } message: { target in
            Text("Create a chat in \(target.workspaceName) on \(target.installationName)? Use the microphone button when you are ready to dictate.")
        }
        // Taken here, where the link consent lives, so a newer tab request
        // always supersedes a waiting link before the shell shows the tab.
        .onChange(of: foregroundIntents.pendingTab, initial: true) {
            guard let tab = foregroundIntents.takePendingTab() else { return }
            runNewChatLink(.invalidated)
            shellTab = tab
        }
        .task(id: foregroundIntents.actions.map(\.id)) {
            // A newer native intent supersedes a link still waiting for readiness.
            if foregroundIntents.pending != nil {
                runNewChatLink(.invalidated)
            }
            await consumeForegroundIntentIfReady()
            // One still waiting gets its answer when its minute is up, even if
            // nothing else changes by then.
            guard let wait = foregroundIntents.timeUntilNextExpiry() else { return }
            try? await Task.sleep(for: .seconds(wait))
            guard !Task.isCancelled else { return }
            await consumeForegroundIntentIfReady()
        }
        .onDisappear {
            runNewChatLink(.invalidated)
            foregroundIntents.discardActions()
        }
        .onChange(of: connectedMachines) { previous, connected in
            // A machine connecting late still owes its intents and activities,
            // which the foreground pass found it too early for.
            Task { await consumeForegroundIntentIfReady() }
            let arrived = Set(connected).subtracting(previous)
            Task { await AidenRemoteLiveActivityManager.shared.reconcileConnectedMachines(of: coordinator, only: arrived) }
            // Only the consent prompt's own machine dropping dismisses it.
            for dropped in Set(previous).subtracting(connected) {
                runNewChatLink(.machineDisconnected(instanceID: dropped))
            }
        }
        .onChange(of: coordinator.installationStore.installations) {
            foregroundIntents.dropUnopenable(on: coordinator)
            if let asking = newChatLink.askingTarget, !retainedNewChatTarget(asking) {
                runNewChatLink(.machineDisconnected(instanceID: asking.instanceID))
            }
        }
        .onChange(of: coordinator.connectionState) { _, state in
            if state == .needsPairing {
                runNewChatLink(.needsPairing)
            } else if state == .connected {
                consumeExternalNewChatIfReady()
                Task { await consumeForegroundIntentIfReady() }
            }
        }
        // A link can wait on a machine other than the selected one.
        .onChange(of: waitingLinkConnectionState) { _, _ in
            consumeExternalNewChatIfReady()
        }
        .onChange(of: coordinator.defaultInstanceId) { _, _ in
            consumeExternalNewChatIfReady()
            // A machine the selection left mid-connect had that attempt stopped.
            if scenePhase == .active {
                Task { await connectScheduler?.foregrounded() }
            }
        }
        .onChange(of: scenePhase) { _, phase in
            let effects = sceneRefresh.handle(.phaseChanged(
                AidenSceneForegroundRefreshMachine.Phase(phase),
                needsPairing: coordinator.connectionState == .needsPairing
            ))
            runSceneRefreshEffects(effects)
        }
    }

    @MainActor
    private func runSceneRefreshEffects(_ effects: [AidenSceneForegroundRefreshMachine.Effect]) {
        for effect in effects {
            switch effect {
            case .startInbox:
                inboxStore.start()
            case .suspendInbox:
                inboxStore.suspend()
            case .foregroundScheduler:
                Task { await connectScheduler?.foregrounded() }
            case .backgroundScheduler:
                connectScheduler?.backgrounded()
            case .reconnectActive(let attempt):
                // The interactive connect is queued first, and it marks itself
                // in flight before it first suspends. The scheduler's pass
                // queued after it then skips the selected machine, so a foreground
                // return makes one attempt there, under the interactive policy.
                // The wait stays on the selected machine alone, so no other
                // machine can hold up the links it releases.
                Task {
                    await coordinator.reconnectActiveInstallation()
                    let followUp = sceneRefresh.handle(.refreshFinished(attempt: attempt))
                    runSceneRefreshEffects(followUp)
                    // Bot routine results land as local notifications when
                    // the app comes to the foreground (there is no push).
                    Task { await AidenBotRoutineNotifier.shared.deliverIfSupported(coordinator: coordinator) }
                    await AidenRemoteLiveActivityManager.shared.reconcileConnectedMachines(of: coordinator)
                }
            case .consumeWaitingLinks:
                consumeExternalNewChatIfReady()
                Task { await consumeForegroundIntentIfReady() }
            case .invalidateLinks:
                runNewChatLink(.invalidated)
            case .markLiveActivitiesStale:
                // An intent that hasn't started stays queued: its minute still
                // runs out, and nothing is made until the app is back in front.
                Task { await AidenRemoteLiveActivityManager.shared.markAllStale() }
            }
        }
    }

    private var waitingLinkConnectionState: AidenRemoteConnectionState? {
        guard let instanceID = newChatLink.waitingEntry?.instanceID else { return nil }
        return coordinator.hosts.connection(for: instanceID)?.connectionState
    }

    @MainActor
    private func receiveExternalNewChat(_ request: AidenNavigationRequest) {
        guard coordinator.acceptLink(request) else { return }
        guard coordinator.connectionState != .needsPairing,
              let instanceID = request.instanceId ?? coordinator.defaultInstanceId,
              let installation = coordinator.installationStore.installations.first(where: { $0.id == instanceID }),
              let origin = try? coordinator.requestContext() else {
            coordinator.presentedError = String(localized: "Connect to Aiden Agent before opening this link.")
            return
        }
        let entry = AidenExternalNewChatQueue.Entry(
            request: request, origin: origin, instanceID: instanceID,
            deviceID: installation.deviceId, pairedAt: installation.createdAt
        )
        runNewChatLink(.received(entry))
        consumeExternalNewChatIfReady()
        if newChatLink.waitingEntry != nil { connectScheduler?.connect(instanceId: instanceID) }
    }

    @MainActor
    private func consumeExternalNewChatIfReady() {
        if foregroundIntents.pending != nil { runNewChatLink(.invalidated); return }
        if coordinator.connectionState == .needsPairing { runNewChatLink(.needsPairing); return }
        guard let entry = newChatLink.waitingEntry else { return }
        let isValid = entry.origin.map(coordinator.isCurrent) == true && coordinator.installationStore.installations.contains {
            $0.id == entry.instanceID && $0.deviceId == entry.deviceID && $0.createdAt == entry.pairedAt
        }
        guard isValid else {
            runNewChatLink(.targetUnavailable)
            return
        }
        let ready = coordinator.isConnected(forLink: entry.instanceID) && scenePhase == .active && !sceneRefresh.isRefreshing
        guard ready else { return }
        let request = AidenNavigationRequest(
            destination: .newChat, instanceId: entry.instanceID,
            workspaceId: entry.request.workspaceId, startsVoice: false
        )
        if let target = coordinator.newChatTarget(for: request, startsVoice: false) {
            runNewChatLink(.becameReady(target: target))
        } else {
            runNewChatLink(.targetUnavailable)
        }
    }

    @MainActor
    private func consumeForegroundIntentIfReady() async {
        guard scenePhase == .active else { return }
        // Each intent waits on its own machine, so the selected machine's
        // reconnect holds up nobody else.
        // Its own task: taking an action restarts the `.task(id:)` this may be
        // running in, and a chat being created must not be cancelled with it.
        Task {
            await foregroundIntents.openWaitingChats(coordinator: coordinator, connect: {
                connectScheduler?.connect(instanceId: $0)
            })
        }
    }

    @MainActor
    private func runNewChatLink(_ event: AidenNewChatLinkMachine.Event) {
        let effects = newChatLink.handle(event)
        showsNewChatConsent = newChatLink.askingTarget != nil
        for effect in effects {
            switch effect {
            case .createChat(let target):
                Task { await createNewChat(target) }
            case .open(let request):
                navigationRequest = request
            case .reportExpired:
                coordinator.presentedError = String(localized: "That link expired. Open the link again to start a new chat.")
            case .reportError(let message):
                coordinator.presentedError = message
            }
        }
    }

    @MainActor
    private func createNewChat(_ target: AidenNewChatLinkConsent.Target) async {
        do {
            let request = try await coordinator.createChat(agreedTo: target, isForeground: { scenePhase == .active })
            runNewChatLink(.finished(id: target.id, route: request, error: nil))
        } catch {
            // A mutation is never retried after an uncertain result.
            let message = retainedNewChatTarget(target) ? error.localizedDescription : nil
            runNewChatLink(.finished(id: target.id, route: nil, error: message))
        }
    }

    private func retainedNewChatTarget(_ target: AidenNewChatLinkConsent.Target) -> Bool {
        coordinator.installationStore.installations.contains {
            $0.id == target.instanceID && $0.deviceId == target.deviceID && $0.createdAt == target.pairedAt
        }
    }

    @MainActor
    private func open(_ request: AidenNavigationRequest) {
        guard coordinator.acceptLink(request) else { return }
        // The route waits for its machine and loads once it answers.
        if let instanceId = request.instanceId ?? coordinator.defaultInstanceId {
            connectScheduler?.connect(instanceId: instanceId)
        }
        navigationRequest = request
    }
}

/// Connection management must remain reachable without a successful connection,
/// including failures where retry is unsafe, such as a changed certificate.
struct AidenConnectionRecoveryView: View {
    @Bindable var coordinator: AidenRemoteCoordinator
    let issue: AidenConnectionIssue
    let switchConnection: () -> Void
    let pairAgain: () -> Void

    @Environment(\.aidenPalette) private var palette

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(issue.title).font(.subheadline.weight(.semibold))
            if let installation = coordinator.installationStore.activeInstallation {
                Text(installation.name).font(.caption.weight(.medium))
                if let last = installation.lastConnectedAt {
                    Text("Last connected \(last.formatted(date: .abbreviated, time: .shortened))")
                        .font(.caption).foregroundStyle(.secondary)
                }
            }
            Text(issue.message).font(.caption).foregroundStyle(.secondary)
            ViewThatFits(in: .horizontal) {
                HStack {
                    recoveryActions
                }
                VStack(alignment: .leading) {
                    recoveryActions
                }
            }
            .buttonStyle(.bordered)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding()
        // Glass and material are for the bars, so this is a plain surface.
        .background(palette.raised)
        .accessibilityElement(children: .contain)
    }

    @ViewBuilder
    private var recoveryActions: some View {
        if issue.canRetry {
            Button("Retry connection") { Task { await coordinator.connectActiveInstallation() } }
        }
        if issue.pairAgain {
            // The computer forgot this device: the one way back is pairing it again.
            Button("Pair again", action: pairAgain)
                .accessibilityHint("Opens pairing, to pair this device with the computer again.")
        } else {
            Button("Switch connection", action: switchConnection)
                .accessibilityHint("Opens Computers, to choose another computer or pair one.")
        }
    }
}

#Preview {
    let appearance = AidenAppearanceStore()
    let haptics = AidenHapticCenter()
    AidenAppearanceRoot(appearance: appearance) {
        let coordinator = AidenRemoteCoordinator(haptics: haptics)
        ContentView(coordinator: coordinator, inboxStore: AidenUnifiedInboxStore(coordinator: coordinator))
    }
    .environment(appearance)
    .environment(haptics)
    .aidenHapticHost(haptics)
}
