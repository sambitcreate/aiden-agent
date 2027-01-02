import Foundation
import Observation

enum AidenInboxDeletion: Equatable {
    case deleted
    /// The machine kept the chat, and a notice says so.
    case failed
    /// The pairing ended or the request was cancelled: there's nothing to report.
    case abandoned
}

/// Every paired machine's chats in one Inbox (spec, "Feed"). While the app is
/// in the foreground (`start()` / `suspend()` / `stop()` follow the scene),
/// revision 73+ machines granting `inbox:events` keep a lightweight invalidation
/// hint stream open to wake their poller immediately on changes and relax timer
/// polling to a 120-second safety heartbeat; revision <= 72 machines (or any
/// machine whose hint stream is down) fall back to standard timer polling.
///
/// Each machine has one `AidenHomeModel`, which does the reading and holds the
/// optimistic edits. This store decides when each machine is read, and turns the
/// models into `snapshots` and `inbox`. A machine's rows follow its connection:
/// a revoked or forgotten machine's rows go as soon as the connection says so,
/// not at the next poll.
///
/// A machine that isn't connected is never polled. It goes to `connectScheduler`,
/// which holds every connect to its limit, and its first poll follows the moment
/// that connect lands.
@MainActor
@Observable
final class AidenUnifiedInboxStore {
    private(set) var snapshots: [String: AidenHostInboxSnapshot] = [:]
    /// Machines the person hid from the Inbox. Search reads them with `snapshots`.
    private(set) var hiddenMachines: Set<String> = []
    /// Built when its inputs change, so a view can read it freely.
    private(set) var inbox = AidenUnifiedInbox()
    /// The whole Inbox, whatever machine or words the one on screen is
    /// narrowed to. Home reads this one.
    private(set) var homeInbox = AidenUnifiedInbox()
    /// `listState` and `refreshFailed` for every machine shown, as Home needs them.
    private(set) var homeListState = AidenInboxListState.loading
    private(set) var homeRefreshFailed = false
    /// What's drawn around the rows to say which machine is which.
    private(set) var roster = AidenMachineRoster()
    /// The tab's badge. Kept apart from `inbox`, so whoever shows it redraws
    /// when the count changes and not with every row. Rows answered from
    /// their Inbox card no longer count, before their machine says so.
    private(set) var needsYouCount = 0
    /// Rows answered from their Inbox card, sent or confirmed, each with the
    /// version of the row the answer was for.
    private(set) var answeredPrompts: [AidenHostObjectID: String] = [:]
    /// Whether the accessory has anything to show. Kept apart from `inbox` for the
    /// same reason as the badge: the shell reads it.
    private(set) var hasRunningChats = false
    private(set) var listState = AidenInboxListState.loading
    /// A listed machine answered with a failure, and saved rows are standing in.
    private(set) var refreshFailed = false
    private(set) var moreChats = AidenInboxMoreChats.none
    /// The newest banner. `perform` clears the others, so there's only ever one.
    private(set) var notice: AidenInboxMachineNotice?
    /// Shared by the Inbox, Bots and Workspaces strips. A machine that stops
    /// being shown, by being hidden, blocked or forgotten, puts this back to
    /// `.all`. One already hidden can still be picked on the Bots and Workspaces
    /// tabs, which list it; the Inbox then lists as `inboxFilter` says.
    var filter: AidenMachineFilter = .all {
        didSet { if filter != oldValue { settle() } }
    }
    /// `filter` as the Inbox reads it: All while it names a machine hidden from
    /// the Inbox.
    private(set) var inboxFilter: AidenMachineFilter = .all
    /// The chat on screen, which is never news.
    var openChat: AidenHostObjectID? {
        didSet { if openChat != oldValue { settle() } }
    }
    var searchText = "" {
        didSet { if searchText != oldValue { settle() } }
    }
    /// Show N more: Earlier past its cap.
    var showsAllEarlier = false {
        didSet { if showsAllEarlier != oldValue { settle() } }
    }
    /// Set by whoever owns the scheduler. Without it an unreachable machine
    /// stays that way until something else connects it.
    @ObservationIgnored weak var connectScheduler: AidenHostConnectScheduler?

    @ObservationIgnored private let hosts: AidenHostRegistry
    @ObservationIgnored private let preferences: AidenMachinePreferencesStore
    @ObservationIgnored private let cache: AidenChatCache
    @ObservationIgnored private let drafts: AidenChatDraftStore
    @ObservationIgnored private let timing: Timing
    @ObservationIgnored private let drawJitter: @MainActor () -> Double
    @ObservationIgnored private let now: @MainActor () -> Date
    @ObservationIgnored private let openHintStream: @MainActor (AidenHostConnection) throws -> AsyncThrowingStream<AidenInboxHintEvent, Error>

    @ObservationIgnored private var machines: [String: Machine] = [:]
    @ObservationIgnored private var pollers: [String: Poller] = [:]
    // Kept apart from `Poller` so `deinit` can reach them.
    @ObservationIgnored private var loops: [String: Task<Void, Never>] = [:]
    @ObservationIgnored private var fetches: [String: Task<Void, Never>] = [:]
    @ObservationIgnored private var hintLoops: [String: Task<Void, Never>] = [:]
    /// Never handed out twice, so a task left from an older poller can't pass
    /// for one of a newer poller's.
    @ObservationIgnored private var lastToken: UInt64 = 0
    @ObservationIgnored private var isRunning = false
    @ObservationIgnored private var isInboxVisible = false
    @ObservationIgnored private var focusedMachine: String?
    @ObservationIgnored private var builtFrom: InboxInputs?
    @ObservationIgnored private var clockReadings = 0
    /// Shown and inside the filter.
    @ObservationIgnored private var listedMachines: [String] = []

    /// Safety heartbeat interval (seconds) used instead of role-based polling
    /// while a machine's `inbox:events` hint stream is live with zero poll failures.
    static let hintStreamSafetyHeartbeatSeconds: Double = 120

    private static let inboxRelevantHintDomains: Set<AidenInboxHintDomain> = [
        .chats, .bots, .workspaces, .runs,
    ]

    init(
        hosts: AidenHostRegistry,
        preferences: AidenMachinePreferencesStore,
        cache: AidenChatCache,
        clock: any Clock<Duration>,
        drafts: AidenChatDraftStore = .shared,
        jitter: @escaping @MainActor () -> Double = { .random(in: AidenInboxPollPolicy.jitterRange) },
        now: @escaping @MainActor () -> Date = { Date() },
        hintStream: @escaping @MainActor (AidenHostConnection) throws -> AsyncThrowingStream<AidenInboxHintEvent, Error> = {
            try $0.client().inboxEvents()
        }
    ) {
        self.hosts = hosts
        self.preferences = preferences
        self.cache = cache
        self.drafts = drafts
        timing = Timing(clock)
        drawJitter = jitter
        self.now = now
        openHintStream = hintStream
        watchMachines()
    }

    deinit {
        loops.values.forEach { $0.cancel() }
        fetches.values.forEach { $0.cancel() }
        hintLoops.values.forEach { $0.cancel() }
    }

    /// Begins polling. A machine's first poll since a cold `start()` (or after
    /// `stop()`) walks up to the cold-start page limit; resuming after
    /// `suspend()` preserves warm pollers so foreground wakes run a single
    /// conditional revalidation instead of re-walking pages and prefetching.
    func start() {
        guard !isRunning else { return }
        isRunning = true
        settle()
    }

    /// Pauses polling on backgrounding without discarding warm poller state
    /// (`hasWalked`), so returning to the foreground runs a single conditional
    /// page-1 revalidation instead of a cold-start walk and transcript storm.
    func suspend() {
        guard isRunning else { return }
        isRunning = false
        for (instanceId, poller) in pollers {
            tellHints(poller, instanceId, .unwanted)
            tell(poller, instanceId, .paused)
        }
    }

    /// Ends every poll, including one still out. Rows stay as they were.
    func stop() {
        guard isRunning || !pollers.isEmpty else { return }
        isRunning = false
        for instanceId in Array(pollers.keys) { endPolling(instanceId) }
    }

    /// Pull to refresh: every connected machine at once. A machine with a poll
    /// already out joins it.
    func refreshAll() async {
        guard isRunning else { return }
        var running: [Task<Void, Never>] = []
        for (instanceId, poller) in pollers {
            guard let connection = hosts.connection(for: instanceId),
                  connection.connectionState == .connected,
                  let fetch = fetch(poller, instanceId, connection) else { continue }
            running.append(fetch)
        }
        for fetch in running { await fetch.value }
    }

    func setInboxVisible(_ visible: Bool) {
        guard visible != isInboxVisible else { return }
        isInboxVisible = visible
        wakeEveryPoller()
    }

    /// The machine with a chat open, which polls fastest while the Inbox shows.
    func setFocusedMachine(_ instanceId: String?) {
        guard instanceId != focusedMachine else { return }
        focusedMachine = instanceId
        wakeEveryPoller()
    }

    /// Chats that aren't done on a machine. Nil for one the Inbox can't read.
    func openChatCount(on instanceId: String) -> Int? {
        guard let snapshot = snapshots[instanceId], !snapshot.isBlocked else { return nil }
        return AidenMachineRoster.openChatCount(in: snapshot.chats)
    }

    /// Bots whose session is running on a machine. Nil for one the Inbox
    /// can't read, so a count is never a guess.
    func runningBotCount(on instanceId: String) -> Int? {
        guard let snapshot = snapshots[instanceId], !snapshot.isBlocked else { return nil }
        return snapshot.bots.filter(AidenBotAttention.isRunning).count
    }

    /// Chats running now on a machine, counted as the running accessory
    /// counts them but whatever the Inbox shows: a machine hidden from the
    /// Inbox, filtered out of it or outside a search still has them.
    func runningChatCount(on instanceId: String) -> Int {
        guard let snapshot = snapshots[instanceId] else { return 0 }
        return AidenUnifiedInbox.make(
            snapshots: [snapshot],
            filter: .all,
            hiddenMachines: [],
            openChat: nil,
            now: now()
        ).running.filter { !$0.isBot }.count
    }

    /// The model that reads `instanceId`, for acting on its rows.
    func homeModel(for instanceId: String) -> AidenHomeModel? {
        machines[instanceId]?.model
    }

    // MARK: The Bots and Workspaces tabs

    /// The Inbox doesn't poll a machine hidden from it, but the Bots tab still
    /// lists that machine's Bots. Reads them once for each connected one. The
    /// Bots tab calls this when it shows and whenever `botsTabReadKey` changes;
    /// the Bots home has no pull to refresh, so nothing else does.
    func readHiddenMachinesBots() async {
        var reads: [Task<Void, Never>] = []
        for connection in hiddenMachinesToRead() {
            guard let machine = machines[connection.instanceId] else { continue }
            reads.append(Task { [weak self] in _ = await self?.learnBots(of: machine, over: connection) })
        }
        guard !reads.isEmpty else { return }
        for read in reads { await read.value }
        settle()
    }

    /// What the Bots tab keys its read of hidden machines on: the machines it
    /// lists, and which hidden ones can be read now. A hidden machine has no
    /// poller, so its coming back online has to change this, or its Bots stay
    /// as they were until the tab is made again.
    var botsTabReadKey: [String] {
        roster.tabMachines.map(\.instanceId) + hiddenMachinesToRead().map { "readable:\($0.instanceId)" }
    }

    private func hiddenMachinesToRead() -> [AidenHostConnection] {
        hosts.ordered.filter { connection in
            !connection.isBlockedFromInbox
                && connection.connectionState == .connected
                && preferences.preferences(for: connection.instanceId).isHidden
        }
    }

    /// The Bots tab under `filter`: each listed machine's Bots, newest first, in
    /// the strip's order. A machine hidden from the Inbox is listed too.
    func botSections() -> [AidenMachineSection<AidenMachineBotRow>] {
        AidenMachineSection.grouped(
            roster.tabMachines.map { label in
                (instanceId: label.instanceId, rows: snapshots[label.instanceId].map(AidenMachineBotRow.rows(of:)) ?? [])
            },
            filter: filter
        )
    }

    /// Whether a machine the Bots tab lists under `filter` has yet to say which
    /// Bots it has.
    var isWaitingForBots: Bool {
        roster.tabMachines.contains { label in
            switch filter {
            case .all: break
            case .machine(let instanceId): guard label.instanceId == instanceId else { return false }
            }
            return snapshots[label.instanceId]?.isWaitingForBots ?? true
        }
    }

    /// The Workspaces tab under `filter`: each listed machine's workspaces by
    /// name, less those archived on this device, in the strip's order. A machine
    /// hidden from the Inbox is listed too. Archived lists only those archived.
    func workspaceSections(
        _ scope: AidenWorkspacesListScope = .active,
        isArchived: (_ instanceId: String, _ workspaceId: String) -> Bool
    ) -> [AidenMachineSection<AidenMachineWorkspaceRow>] {
        AidenMachineSection.grouped(
            roster.tabMachines.compactMap { label in
                guard let connection = hosts.connection(for: label.instanceId) else { return nil }
                let rows = AidenMachineWorkspaceRow.rows(
                    instanceId: label.instanceId,
                    deviceId: connection.installation.deviceId,
                    workspaces: connection.workspaces,
                    archived: scope == .archived,
                    isArchived: { isArchived(label.instanceId, $0) }
                )
                return (instanceId: label.instanceId, rows: rows)
            },
            filter: filter
        )
    }

    /// The machines the Workspaces tab draws from under `filter`, with or
    /// without rows yet: a machine still bringing its first list has no
    /// section under All, but it still holds the list's skeletons.
    var workspaceMachineIDs: [String] {
        roster.tabMachines.map(\.instanceId).filter { instanceId in
            switch filter {
            case .all: true
            case .machine(let shown): instanceId == shown
            }
        }
    }

    /// How far each of `workspaceMachineIDs` has got with its workspace list.
    func workspaceHostLoads() -> [AidenWorkspacesListPlaceholder.HostLoad] {
        workspaceMachineIDs.compactMap { instanceId in
            hosts.connection(for: instanceId).map {
                .init(connectionState: $0.connectionState, hasLoadedWorkspaces: !$0.workspaces.isEmpty)
            }
        }
    }

    // MARK: Acting on rows

    /// One swipe, on the model the row is drawn from, so its optimistic edit is
    /// the one on screen. A row is acted on over its own machine, selected or not.
    func perform(_ action: AidenInboxRowAction, on id: AidenHostObjectID) async {
        guard let (model, connection) = owner(of: id) else { return }
        machines.values.forEach { $0.model.inboxNotice = nil }
        func triage(_ change: AidenChatTriageChange) async {
            await model.setTriage(change, chatID: id.objectId, host: connection, isOpen: id == openChat, now: now())
        }
        switch action {
        case .markRead: await model.markRead(chatID: id.objectId, host: connection)
        case .done: await triage(.done(true))
        case .undone: await triage(.done(false))
        case .snooze(let option): await triage(.snooze(until: option.until))
        case .wake: await triage(.wake)
        case .delete: await delete(id)
        }
    }

    /// The row goes at once. If the machine doesn't take the delete it comes back
    /// where it was, and a notice says so.
    @discardableResult
    func delete(_ id: AidenHostObjectID) async -> AidenInboxDeletion {
        guard let (model, connection) = owner(of: id), let context = try? connection.homeContext(),
              let index = model.chats.firstIndex(where: { $0.id == id.objectId }) else { return .abandoned }
        let connectBefore = connection.connectionGeneration
        let row = model.chats[index]
        machines.values.forEach { $0.model.inboxNotice = nil }
        model.removeChat(id: id.objectId)
        do {
            let client = try connection.homeClient(for: context)
            // The machine wants the chat's current revision, and a row can be behind.
            let current = try await client.chat(id: id.objectId)
            guard connection.holdsHomeContext(context) else { return .abandoned }
            try await client.removeChat(id: id.objectId, revision: current.revision)
            guard connection.holdsHomeContext(context) else { return .abandoned }
            await cache.removeChat(instanceId: id.instanceId, chatId: id.objectId)
            await drafts.remove(instanceId: id.instanceId, chatId: id.objectId)
            // The machine lets the chat's hidden folder go with it. The chat is gone either way.
            try? await connection.refreshWorkspacesForPoll()
            return .deleted
        } catch {
            if (error as? AidenRemoteClientError)?.isCredentialRevoked == true {
                // Its rows go with it, so there's nothing to bring back.
                _ = await connection.handlePollError(error, sinceConnect: connectBefore)
                return .abandoned
            }
            guard connection.holdsHomeContext(context) else { return .abandoned }
            model.restoreChat(row, at: index)
            guard !aidenIsCancellation(error) else { return .abandoned }
            model.inboxNotice = AidenInboxNotice(message: String(localized: "Couldn’t delete that chat. It’s back where it was."))
            // The answer may be what was lost, with the chat gone after all.
            _ = await model.pollChats(host: connection, walkingPages: false, now: now())
            return .failed
        }
    }

    /// Undo is sent against the swipe's own revision, so a notice without one
    /// offers none rather than writing unconditionally.
    func undo(_ notice: AidenInboxMachineNotice) async {
        guard let model = homeModel(for: notice.instanceId),
              let connection = hosts.connection(for: notice.instanceId),
              let undo = notice.notice.undo, let chatID = notice.notice.chatID,
              let revision = notice.notice.revision else { return }
        model.inboxNotice = nil
        await model.setTriage(undo, chatID: chatID, host: connection, now: now(), undoRevision: revision)
    }

    func dismissNotice() {
        guard let notice else { return }
        homeModel(for: notice.instanceId)?.inboxNotice = nil
    }

    /// A row from an older pairing of a machine goes nowhere: `id` was issued to
    /// a device that machine no longer knows, or the store no longer reads.
    private func owner(of id: AidenHostObjectID) -> (AidenHomeModel, AidenHostConnection)? {
        guard let machine = machines[id.instanceId], machine.lease.deviceId == id.deviceId,
              let connection = hosts.connection(for: id.instanceId),
              connection.installation.deviceId == id.deviceId else { return nil }
        return (machine.model, connection)
    }

    /// The machine that owns a row, for an Inbox card reading or answering its
    /// prompt. Nil when the row is from an older pairing.
    func promptHost(for id: AidenHostObjectID) -> AidenHostConnection? { owner(of: id)?.1 }

    /// The Inbox cards' answers, sent or confirmed: those rows stop counting
    /// as needing the person at once, until their machine lists a newer
    /// version of them.
    func setAnsweredPrompts(_ versions: [AidenHostObjectID: String]) {
        guard versions != answeredPrompts else { return }
        answeredPrompts = versions
        countNeedsYou()
    }

    /// A card's answer landed: reads that row's machine now, so the row moves
    /// on without waiting for the next poll. Joins a read already out.
    func refreshMachine(of id: AidenHostObjectID) {
        guard isRunning,
              let poller = pollers[id.instanceId],
              let connection = hosts.connection(for: id.instanceId),
              connection.connectionState == .connected else { return }
        _ = fetch(poller, id.instanceId, connection)
    }

    private func countNeedsYou() {
        let count = inbox.needsYouCount(excluding: inbox.answeredRows(answeredPrompts))
        if count != needsYouCount { needsYouCount = count }
    }

    // MARK: Reading on demand

    /// Older chats, from every listed machine that has them, each at its own pace.
    func loadMoreChats() async {
        let reads = listedMachines.compactMap { instanceId -> Task<Void, Never>? in
            guard let model = homeModel(for: instanceId), model.nextChatCursor != nil,
                  let connection = hosts.connection(for: instanceId) else { return nil }
            return Task { await model.loadMoreChats(host: connection) }
        }
        for read in reads { await read.value }
    }

    /// Try Again: reads the machines that are connected, and queues the rest.
    func retry() async {
        for instanceId in listedMachines where hosts.connection(for: instanceId)?.connectionState != .connected {
            connectScheduler?.connect(instanceId: instanceId)
        }
        await refreshAll()
    }

    /// An offline row's Reconnect: this machine only, through the same queue.
    func reconnect(_ instanceId: String) {
        connectScheduler?.connect(instanceId: instanceId)
    }

    /// Snoozes end and Earlier ages out on this phone's clock, with no change on
    /// any machine to say so.
    func refreshClock() {
        clockReadings += 1
        settle()
    }

    // MARK: Following the machines

    /// Re-reads every machine each time anything read here changes, so a
    /// connection that says it was revoked needs no poll to be believed.
    private func watchMachines() {
        let readings = withObservationTracking {
            readMachines()
        } onChange: { [weak self] in
            Task { @MainActor [weak self] in self?.watchMachines() }
        }
        apply(readings)
    }

    private func settle() {
        apply(readMachines())
    }

    /// Reading a machine's preferences is what assigns its colour, so a machine
    /// has one by the time a view asks.
    private func readMachines() -> [MachineReading] {
        hosts.ordered.map { connection in
            let isBlocked = connection.isBlockedFromInbox
            let isHidden = preferences.preferences(for: connection.instanceId).isHidden
            let machine = isBlocked ? nil : machine(for: connection)
            let workspaces = connection.workspaces
            return MachineReading(
                connection: connection,
                installation: connection.installation,
                machine: machine,
                chats: machine?.model.chats ?? [],
                workspaceNames: isBlocked ? [:] : workspaces.isEmpty ? machine?.savedWorkspaceNames ?? [:] : Self.names(of: workspaces),
                isConnected: connection.connectionState == .connected,
                connectionGeneration: connection.connectionGeneration,
                hasInboxEvents: connection.installation.hasNegotiatedAccess(to: .inboxEvents),
                isOnline: connection.isKnownOnline,
                isOffline: connection.isKnownOffline,
                isReconnecting: connection.isConnectInFlight,
                isBlocked: isBlocked,
                isHidden: isHidden,
                supportsReadState: connection.server?.supportsChatReadState == true,
                supportsTriage: connection.server?.supportsChatTriage == true
                    && connection.installation.hasNegotiatedAccess(to: .chatWrite),
                bots: Self.readsBots(connection) ? machine?.bots ?? [] : [],
                isWaitingForBots: Self.readsBots(connection) && machine?.hasAnsweredForBots == false
                    && (connection.connectionState == .connected || connection.connectionState == .connecting),
                loadState: machine?.model.chatListLoadState ?? .unresolved,
                pagination: machine?.model.paginationState ?? .idle,
                hasMoreChats: machine?.model.nextChatCursor != nil,
                notice: machine?.model.inboxNotice
            )
        }
    }

    /// The record for this pairing of the machine. A re-pairing starts again, so
    /// nothing from the old lease can land on the new one.
    private func machine(for connection: AidenHostConnection) -> Machine {
        let lease = Lease(deviceId: connection.installation.deviceId, hostGeneration: connection.hostGeneration)
        let instanceId = connection.instanceId
        if let machine = machines[instanceId], machine.lease == lease { return machine }
        endPolling(instanceId)
        let machine = Machine(lease: lease, model: AidenHomeModel(chatCache: cache))
        machines[instanceId] = machine
        let cache = cache
        machine.savedRows = Task { [weak self] in
            await machine.model.showSavedChats(host: connection)
            machine.savedWorkspaceNames = Self.names(of: await cache.loadWorkspaces(instanceId: instanceId) ?? [])
            self?.settle()
        }
        return machine
    }

    private static func names(of workspaces: [AidenWorkspace]) -> [String: String] {
        Dictionary(workspaces.map { ($0.id, AidenNoWorkspace.label(for: $0)) }, uniquingKeysWith: { first, _ in first })
    }

    private func apply(_ readings: [MachineReading]) {
        let present = Set(readings.map(\.connection.instanceId))
        for instanceId in machines.keys where !present.contains(instanceId) {
            endPolling(instanceId)
            machines[instanceId] = nil
        }
        var latest: [String: AidenHostInboxSnapshot] = [:]
        for reading in readings {
            let connection = reading.connection
            if reading.isBlocked {
                endPolling(connection.instanceId)
                machines[connection.instanceId] = nil
            }
            latest[connection.instanceId] = AidenHostInboxSnapshot(
                instanceId: connection.instanceId,
                deviceId: connection.installation.deviceId,
                chats: reading.chats,
                workspaceNames: reading.workspaceNames,
                isOnline: reading.isOnline,
                isBlocked: reading.isBlocked,
                fetchedAt: reading.machine?.fetchedAt,
                supportsReadState: reading.supportsReadState,
                supportsTriage: reading.supportsTriage,
                bots: reading.bots,
                isWaitingForBots: reading.isWaitingForBots
            )
        }
        if latest != snapshots { snapshots = latest }
        if isRunning { followPollers(readings) }

        let shown = readings.filter { !$0.isBlocked && !$0.isHidden }
        let hidden = Set(readings.filter(\.isHidden).map(\.connection.instanceId))
        if case .machine(let instanceId) = filter {
            let isUsable = readings.contains { $0.connection.instanceId == instanceId && !$0.isBlocked }
            let wasJustHidden = hidden.contains(instanceId) && !hiddenMachines.contains(instanceId)
            if !isUsable || wasJustHidden {
                filter = .all
                return
            }
        }
        if hidden != hiddenMachines { hiddenMachines = hidden }
        let listedFilter: AidenMachineFilter
        if case .machine(let instanceId) = filter, hidden.contains(instanceId) {
            listedFilter = .all
        } else {
            listedFilter = filter
        }
        if listedFilter != inboxFilter { inboxFilter = listedFilter }
        let inputs = InboxInputs(
            snapshots: snapshots,
            filter: listedFilter,
            hiddenMachines: hidden,
            openChat: openChat,
            searchText: searchText,
            showsAllEarlier: showsAllEarlier,
            clockReadings: clockReadings
        )
        if inputs != builtFrom {
            builtFrom = inputs
            let rebuilt = AidenUnifiedInbox.make(
                snapshots: Array(snapshots.values),
                filter: listedFilter,
                hiddenMachines: hidden,
                openChat: openChat,
                now: now(),
                searchText: searchText,
                showAllEarlier: showsAllEarlier
            )
            if rebuilt != inbox { inbox = rebuilt }
            let whole = listedFilter == .all && searchText.isEmpty ? rebuilt : AidenUnifiedInbox.make(
                snapshots: Array(snapshots.values), filter: .all, hiddenMachines: hidden, openChat: openChat, now: now()
            )
            if whole != homeInbox { homeInbox = whole }
            countNeedsYou()
            let hasRunning = !rebuilt.running.isEmpty
            if hasRunning != hasRunningChats { hasRunningChats = hasRunning }
        }
        describeTheList(shown: shown, hasHiddenMachines: !hidden.isEmpty)
        let described = describeTheMachines(readings, shown: shown)
        if described != roster { roster = described }
    }

    private func describeTheMachines(_ readings: [MachineReading], shown: [MachineReading]) -> AidenMachineRoster {
        let labels = AidenMachineLabel.labels(connections: readings.map(\.connection), preferences: preferences)
        func label(_ reading: MachineReading) -> AidenMachineLabel? { labels[reading.connection.instanceId] }
        return AidenMachineRoster(
            labels: labels,
            visible: shown.compactMap(label),
            offline: shown.filter(\.isOffline).compactMap { reading in
                label(reading).map {
                    AidenMachineRoster.OfflineMachine(
                        label: $0,
                        lastSeen: reading.installation.lastConnectedAt,
                        isReconnecting: reading.isReconnecting
                    )
                }
            },
            online: readings.filter(\.isOnline).count,
            total: readings.count,
            usable: readings.filter { !$0.isBlocked }.count,
            tabMachines: readings.filter { !$0.isBlocked }.compactMap(label)
        )
    }

    /// Everything the list says besides its rows.
    private func describeTheList(shown: [MachineReading], hasHiddenMachines: Bool) {
        let listed = shown.filter { inboxFilter == .all || inboxFilter == .machine($0.connection.instanceId) }
        listedMachines = listed.map(\.connection.instanceId)

        let state = AidenInboxListState.make(
            hasRows: hasRunningChats || !(inbox.needsYou.isEmpty && inbox.updates.isEmpty && inbox.earlier.isEmpty),
            machines: listed.map(\.read),
            hasHiddenMachines: hasHiddenMachines
        )
        if state != listState { listState = state }

        // A list with nothing else to show says this itself.
        var failed = listed.contains { $0.read.failure != nil }
        if case .failed = state { failed = false }
        if failed != refreshFailed { refreshFailed = failed }

        let whole = AidenInboxListState.make(
            hasRows: !(homeInbox.running.isEmpty && homeInbox.needsYou.isEmpty && homeInbox.updates.isEmpty
                && homeInbox.earlier.isEmpty),
            machines: shown.map(\.read),
            hasHiddenMachines: hasHiddenMachines
        )
        if whole != homeListState { homeListState = whole }
        let anyFailed = shown.contains { $0.read.failure != nil }
        if anyFailed != homeRefreshFailed { homeRefreshFailed = anyFailed }

        let more = AidenInboxMoreChats.make(listed)
        if more != moreChats { moreChats = more }

        let newest = shown
            .compactMap { reading in
                reading.notice.map { AidenInboxMachineNotice(instanceId: reading.connection.instanceId, notice: $0) }
            }
            .max { $0.notice.postedAt < $1.notice.postedAt }
        if newest != notice { notice = newest }
    }

    // MARK: Polling

    /// Hidden machines aren't read: nothing shows them.
    private func followPollers(_ readings: [MachineReading]) {
        let wanted = readings.filter { !$0.isBlocked && !$0.isHidden }
        let wantedIDs = Set(wanted.map(\.connection.instanceId))
        let countBefore = pollers.count
        for instanceId in pollers.keys where !wantedIDs.contains(instanceId) { endPolling(instanceId) }
        var changed = pollers.count != countBefore
        for reading in wanted {
            let instanceId = reading.connection.instanceId
            let readsChatList = AidenHomeLoadPlan.readsChatList(reading.installation)
            let readsBots = Self.readsBots(reading.connection)
            guard let poller = pollers[instanceId] else {
                let poller = Poller(
                    isConnected: reading.isConnected,
                    readsChatList: readsChatList,
                    readsBots: readsBots,
                    hasInboxEvents: reading.hasInboxEvents,
                    connectionGeneration: reading.connectionGeneration
                )
                pollers[instanceId] = poller
                tell(poller, instanceId, .resumed(nextToken()))
                syncHintStream(for: reading, poller: poller)
                changed = true
                continue
            }
            if poller.cycle.run == nil {
                tell(poller, instanceId, .resumed(nextToken()))
                changed = true
            }
            let scopeChanged = readsChatList != poller.readsChatList || readsBots != poller.readsBots
            if (reading.isConnected && !poller.isConnected) || (reading.isConnected && scopeChanged) {
                // However it got connected—or if a silent revalidation changed
                // what this phone is allowed to read—poll now so rows match.
                tell(poller, instanceId, .asked)
            }
            poller.isConnected = reading.isConnected
            poller.readsChatList = readsChatList
            poller.readsBots = readsBots
            syncHintStream(for: reading, poller: poller)
        }
        // One machine more or fewer can change who is the only machine.
        if changed { wakeEveryPoller() }
    }

    private func endPolling(_ instanceId: String) {
        guard let poller = pollers[instanceId] else { return }
        tellHints(poller, instanceId, .unwanted)
        tell(poller, instanceId, .paused)
        pollers[instanceId] = nil
    }

    private func nextToken() -> UInt64 {
        lastToken += 1
        return lastToken
    }

    private func tell(_ poller: Poller, _ instanceId: String, _ event: AidenInboxPollMachine.Event) {
        for effect in poller.cycle.handle(event) {
            switch effect {
            case .startLoop(let run):
                loops[instanceId] = pollLoop(instanceId, run: run)
            case .stopLoop:
                loops.removeValue(forKey: instanceId)?.cancel()
                fetches.removeValue(forKey: instanceId)?.cancel()
                machines[instanceId]?.model.cancelTranscriptPrefetch()
                poller.nap?.cancel()
                poller.nap = nil
            case .wake:
                poller.nap?.cancel()
            }
        }
    }

    // MARK: Invalidation hint streams (contract revision 73)

    private func syncHintStream(for reading: MachineReading, poller: Poller) {
        let instanceId = reading.connection.instanceId
        let wantsHints = reading.isConnected && reading.hasInboxEvents
        let connectionChanged = reading.connectionGeneration != poller.connectionGeneration
        let grantChanged = reading.hasInboxEvents != poller.hasInboxEvents
        poller.hasInboxEvents = reading.hasInboxEvents
        poller.connectionGeneration = reading.connectionGeneration
        guard wantsHints else { return tellHints(poller, instanceId, .unwanted) }
        tellHints(poller, instanceId, connectionChanged || grantChanged ? .changed(nextToken()) : .wanted(nextToken()))
    }

    private func tellHints(_ poller: Poller, _ instanceId: String, _ event: AidenInboxHintMachine.Event) {
        for effect in poller.hints.handle(event) {
            switch effect {
            case .open(let token):
                hintLoops[instanceId] = listen(to: instanceId, as: token)
            case .close:
                hintLoops.removeValue(forKey: instanceId)?.cancel()
            case .backOff(let token, let failures):
                hintLoops[instanceId] = Task { [weak self] in
                    try? await Task.sleep(for: AidenInboxHintMachine.backoff(failures: failures))
                    guard let self, let poller = self.pollers[instanceId] else { return }
                    self.tellHints(poller, instanceId, .retried(token))
                }
            case .wakePoller:
                poller.nap?.cancel()
            case .pollNow:
                tell(poller, instanceId, .asked)
            }
        }
    }

    /// One stream, from opening it to its end. Holds no reference to the store
    /// while it waits for the machine to say something.
    private func listen(to instanceId: String, as token: UInt64) -> Task<Void, Never> {
        Task { [weak self] in
            guard let connection = self?.hosts.connection(for: instanceId),
                  connection.connectionState == .connected,
                  connection.installation.hasNegotiatedAccess(to: .inboxEvents) else {
                self?.endStream(instanceId, .gaveUp(token))
                return
            }
            let connectBefore = connection.connectionGeneration
            do {
                guard let stream = try self?.openHintStream(connection) else { return }
                for try await event in stream {
                    guard let self, let poller = self.pollers[instanceId], poller.hints.isCurrent(token) else { return }
                    switch event {
                    case .ready: self.tellHints(poller, instanceId, .ready(token))
                    case .hint(let domains): self.handleInboxHint(domains, for: poller, instanceId)
                    }
                }
                self?.endStream(instanceId, .lost(token))
            } catch is CancellationError {
                self?.endStream(instanceId, .gaveUp(token))
            } catch {
                let clientError = error as? AidenRemoteClientError
                if clientError?.isCredentialRevoked == true {
                    guard self?.pollers[instanceId]?.hints.isCurrent(token) == true else { return }
                    self?.endStream(instanceId, .gaveUp(token))
                    _ = await connection.handlePollError(error, sinceConnect: connectBefore)
                } else if case .server(let statusCode, _) = clientError, statusCode == 403 || statusCode == 404 {
                    self?.endStream(instanceId, .gaveUp(token))
                } else {
                    self?.endStream(instanceId, .lost(token))
                }
            }
        }
    }

    private func endStream(_ instanceId: String, _ event: AidenInboxHintMachine.Event) {
        guard let poller = pollers[instanceId] else { return }
        tellHints(poller, instanceId, event)
    }

    private func handleInboxHint(_ domains: [AidenInboxHintDomain], for poller: Poller, _ instanceId: String) {
        guard domains.contains(where: { Self.inboxRelevantHintDomains.contains($0) }) else { return }
        if domains.contains(.workspaces) {
            poller.workspacesHinted = true
        }
        tell(poller, instanceId, .asked)
    }

    private func wakeEveryPoller() {
        pollers.values.forEach { $0.nap?.cancel() }
    }

    /// Holds no reference to the store while it sleeps, so the store can go.
    private func pollLoop(_ instanceId: String, run: UInt64) -> Task<Void, Never> {
        Task { [weak self] in
            while !Task.isCancelled {
                guard let nap = await self?.step(instanceId, run: run) else { return }
                await withTaskCancellationHandler {
                    await nap.value
                } onCancel: {
                    nap.cancel()
                }
            }
        }
    }

    /// Polls if the machine is due, and returns the sleep until it next is.
    /// That sleep is cut short by a wake, and the wait is worked out again, so a
    /// role changing moves the next poll without ever putting it off.
    private func step(_ instanceId: String, run: UInt64) async -> Task<Void, Never>? {
        guard isRunning, !Task.isCancelled,
              let poller = pollers[instanceId], poller.cycle.run == run else { return nil }
        if wait(for: poller, instanceId) <= .zero { await tick(poller, instanceId, run: run) }
        guard isRunning, !Task.isCancelled,
              poller.cycle.run == run else { return nil }
        let wait = wait(for: poller, instanceId)
        let timing = timing
        let nap = Task { _ = try? await timing.sleep(wait) }
        poller.nap = nap
        return nap
    }

    private func wait(for poller: Poller, _ instanceId: String) -> Duration {
        guard !poller.cycle.isDue, let sinceLastPoll = poller.sinceLastPoll else { return .zero }
        let baseDelay: Duration
        if poller.hints.isLive, poller.failures == 0 {
            let clampedJitter = min(
                max(poller.jitter, AidenInboxPollPolicy.jitterRange.lowerBound),
                AidenInboxPollPolicy.jitterRange.upperBound
            )
            baseDelay = .seconds(Self.hintStreamSafetyHeartbeatSeconds * (1 + clampedJitter))
        } else {
            baseDelay = AidenInboxPollPolicy.delay(
                role: role(of: instanceId),
                failures: poller.failures,
                jitter: poller.jitter
            )
        }
        return baseDelay - sinceLastPoll()
    }

    private func role(of instanceId: String) -> AidenInboxPollRole {
        guard isInboxVisible else { return .inboxHidden }
        return instanceId == focusedMachine || pollers.count == 1 ? .focused : .background
    }

    private func tick(_ poller: Poller, _ instanceId: String, run: UInt64) async {
        guard let connection = hosts.connection(for: instanceId) else { return }
        poller.startCycle(timing: timing, jitter: drawJitter())
        let isConnected = connection.connectionState == .connected
        // Joining a read already out isn't the poll that was asked for: that
        // read may have been answered before the change it was asked about.
        if !isConnected || fetches[instanceId] == nil { tell(poller, instanceId, .turnTaken(run)) }
        if isConnected {
            await fetch(poller, instanceId, connection)?.value
        } else if !connection.isConnectInFlight {
            if connection.isKnownOffline { poller.failures += 1 }
            connectScheduler?.connect(instanceId: instanceId)
        }
    }

    /// One read of a connected machine, shared with anyone who asks while it's
    /// out. It isn't tied to a caller, so a pull that's cancelled leaves it to
    /// finish as an ordinary poll.
    private func fetch(
        _ poller: Poller,
        _ instanceId: String,
        _ connection: AidenHostConnection
    ) -> Task<Void, Never>? {
        if let running = fetches[instanceId] { return running }
        guard isRunning, let machine = machines[instanceId] else { return nil }
        poller.startCycle(timing: timing, jitter: poller.jitter)
        let read = nextToken()
        tell(poller, instanceId, .readBegan(read))
        let walkingPages = !poller.hasWalked
        let startedAt = now()
        let connectBefore = connection.connectionGeneration
        let task = Task { [weak self] in
            // A poll that fails has only the saved rows to leave on screen.
            await machine.savedRows?.value
            guard !Task.isCancelled else { return }
            // The Bots are read alongside the chats, so a slow list holds up neither.
            async let botsRead = self?.learnBots(of: machine, over: connection)
            var result = await machine.model.pollChats(host: connection, walkingPages: walkingPages, now: startedAt)
            if case .loaded = result, let self {
                let forceWorkspaceRefresh: Bool
                if poller.cycle.isReading(read), poller.workspacesHinted {
                    poller.workspacesHinted = false
                    forceWorkspaceRefresh = true
                } else {
                    forceWorkspaceRefresh = false
                }
                let workspaceOutcome = await self.learnWorkspaces(
                    of: machine,
                    over: connection,
                    force: forceWorkspaceRefresh
                )
                if forceWorkspaceRefresh, !workspaceOutcome.clearedHint, poller.cycle.isReading(read) {
                    poller.workspacesHinted = true
                }
                result = workspaceOutcome.result
            }
            let bots = await botsRead
            if case .loaded = result, let bots { result = bots }
            await self?.finish(
                result,
                walkingPages: walkingPages,
                connectBefore: connectBefore,
                read: read,
                machine: machine,
                poller: poller,
                connection: connection
            )
        }
        fetches[instanceId] = task
        return task
    }

    /// A chat shows only under a workspace its machine has named, and a poll
    /// reads chats alone, so a chat from a workspace made since the last connect
    /// asks for the list once. An id the list doesn't hold isn't asked about again.
    /// A 5xx hasn't answered that, so the next polls ask, up to
    /// `AidenInboxPollPolicy.workspaceReadLimit` reads for each id.
    private func learnWorkspaces(
        of machine: Machine,
        over connection: AidenHostConnection,
        force: Bool = false
    ) async -> (result: AidenHomePollResult, clearedHint: Bool) {
        let unknown = machine.workspaceLookups.unanswered(
            Set(machine.model.chats.map(\.workspaceId)).subtracting(connection.workspaces.map(\.id))
        )
        guard force || !unknown.isEmpty else { return (.loaded, true) }
        do {
            try await connection.refreshWorkspacesForPoll()
        } catch let error where aidenIsCancellation(error) {
            return (.abandoned, false)
        } catch let error as AidenRemoteClientError where error.isCredentialRevoked {
            return (.failed(error), false)
        } catch AidenRemoteClientError.server(let statusCode, _) where statusCode >= 500 {
            // The machine is there and the rows are read, so this poll did its job.
            machine.workspaceLookups.record(.unavailable, for: unknown)
            return (.loaded, false)
        } catch AidenRemoteClientError.server(_, _) {
            // Refused rather than down: asking again would get the same answer.
            machine.workspaceLookups.record(.answered, for: unknown)
            return (.loaded, true)
        } catch {
            return (.failed(error), false)
        }
        machine.workspaceLookups.record(.answered, for: unknown)
        return (.loaded, true)
    }

    /// A machine's Bots, read with its chats. A machine that hasn't granted this
    /// phone `bot:read` is never asked. A read that doesn't land keeps the Bots
    /// last seen, as a failed poll keeps its rows, unless the machine said this
    /// pairing is over. It goes over the probe client, as the chat read does, so
    /// a machine that can't be reached fails fast instead of holding the poll
    /// (and a pull to refresh) until the network comes back.
    private func learnBots(of machine: Machine, over connection: AidenHostConnection) async -> AidenHomePollResult {
        guard Self.readsBots(connection) else {
            machine.bots = []
            machine.botsETag = nil
            return .loaded
        }
        do {
            let client = try connection.probeClient()
            let result = try await client.botsConditional(ifNoneMatch: machine.botsETag)
            guard machines[connection.instanceId] === machine else { return .abandoned }
            switch result {
            case .notModified:
                // 304: keep current Bots without decoding or mutating state.
                break
            case .modified(let list, let etag):
                if machine.bots != list.bots {
                    machine.bots = list.bots
                }
                machine.botsETag = etag
            }
        } catch let error where aidenIsCancellation(error) {
            return .abandoned
        } catch let error as AidenRemoteClientError where error.isCredentialRevoked {
            return .failed(error)
        } catch {
            // The chats are read, so this poll did its job.
            guard machines[connection.instanceId] === machine else { return .abandoned }
        }
        if !machine.hasAnsweredForBots {
            machine.hasAnsweredForBots = true
            settle()
        }
        return .loaded
    }

    private static func readsBots(_ connection: AidenHostConnection) -> Bool {
        connection.installation.hasNegotiatedAccess(to: .botRead)
    }

    private func finish(
        _ result: AidenHomePollResult,
        walkingPages: Bool,
        connectBefore: Int,
        read: UInt64,
        machine: Machine,
        poller: Poller,
        connection: AidenHostConnection
    ) async {
        let instanceId = connection.instanceId
        guard isRunning, !Task.isCancelled, poller.cycle.isReading(read) else { return }
        let run = poller.cycle.run
        fetches[instanceId] = nil
        tell(poller, instanceId, .readEnded(read))
        switch result {
        case .loaded:
            poller.failures = 0
            if walkingPages {
                poller.hasWalked = true
                // Saved so a first open works once the machine has gone.
                machine.model.prefetchRecentTranscripts(host: connection)
            }
            machine.fetchedAt = now()
            settle()
        case .abandoned:
            break
        case .failed(let error):
            if await connection.handlePollError(error, sinceConnect: connectBefore), poller.cycle.run == run {
                poller.failures += 1
            }
        }
    }
}

/// Whether one machine's poller is asleep, has a poll to make, or has one out.
/// Each loop is a `run` and each read a token of its own, so a task left from
/// an earlier one changes nothing.
struct AidenInboxPollMachine: Equatable, Sendable {
    typealias Token = UInt64

    enum State: Equatable, Sendable {
        /// The app is in the background, or polling ended.
        case paused
        /// Asleep until its delay has passed.
        case waiting(run: Token)
        /// Polls at its next turn, whatever its delay.
        case due(run: Token)
        /// A read is out, begun by the loop or by someone else. `asksAgain`
        /// when something changed since, which the read may have missed.
        case reading(run: Token, read: Token, asksAgain: Bool)
    }

    enum Event: Equatable, Sendable {
        case resumed(Token)
        case paused
        case asked
        /// The loop woke with a poll to make.
        case turnTaken(Token)
        case readBegan(Token)
        case readEnded(Token)
    }

    enum Effect: Equatable, Sendable {
        case startLoop(Token)
        case stopLoop
        /// Ends the loop's sleep.
        case wake
    }

    private(set) var state: State = .paused

    var run: Token? {
        switch state {
        case .paused: nil
        case .waiting(let run), .due(let run), .reading(let run, _, _): run
        }
    }

    var isDue: Bool {
        switch state {
        case .paused, .waiting: false
        case .due: true
        case .reading(_, _, let asksAgain): asksAgain
        }
    }

    func isReading(_ token: Token) -> Bool {
        if case .reading(_, token, _) = state { return true }
        return false
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (state, event) {
        case (.paused, .resumed(let run)):
            state = .due(run: run)
            return [.startLoop(run)]
        case (.paused, .paused):
            return []
        case (.waiting, .paused), (.due, .paused), (.reading, .paused):
            state = .paused
            return [.stopLoop]
        case (.waiting(let run), .asked), (.due(let run), .asked):
            state = .due(run: run)
            return [.wake]
        case (.reading(let run, let read, _), .asked):
            state = .reading(run: run, read: read, asksAgain: true)
            return [.wake]
        case (.waiting(let run), .turnTaken(let token)), (.due(let run), .turnTaken(let token)):
            guard token == run else { return [] }
            state = .waiting(run: run)
            return []
        case (.reading(let run, let read, _), .turnTaken(let token)):
            guard token == run else { return [] }
            state = .reading(run: run, read: read, asksAgain: false)
            return []
        case (.waiting(let run), .readBegan(let read)), (.due(let run), .readBegan(let read)):
            state = .reading(run: run, read: read, asksAgain: false)
            return []
        case (.reading(let run, let read, let asksAgain), .readEnded(let token)):
            guard token == read else { return [] }
            state = asksAgain ? .due(run: run) : .waiting(run: run)
            return []
        case (.paused, .turnTaken), (.paused, .readEnded), (.waiting, .readEnded), (.due, .readEnded):
            return []
        case (.paused, .asked), (.paused, .readBegan),
             (.waiting, .resumed), (.due, .resumed), (.reading, .resumed), (.reading, .readBegan):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []
        }
    }
}

/// Where one machine's invalidation stream stands. A token names one stream,
/// with every retry of it, so one that was replaced can't speak for the next.
struct AidenInboxHintMachine: Equatable, Sendable {
    typealias Token = UInt64

    enum State: Equatable, Sendable {
        case off
        /// `failures` in a row since a stream last said it was ready.
        case opening(Token, failures: Int)
        /// The machine says when something changes, so the poller relaxes.
        case live(Token)
        case backingOff(Token, failures: Int)
        /// The machine turned the stream down, so this connection asks no more.
        case givenUp
    }

    enum Event: Equatable, Sendable {
        /// The machine is connected and offers hints. The token is for a stream
        /// that has to be opened, and unused when there is one.
        case wanted(Token)
        /// As `wanted`, over a new connection or under a new grant.
        case changed(Token)
        case unwanted
        case ready(Token)
        case lost(Token)
        case retried(Token)
        case gaveUp(Token)
    }

    enum Effect: Equatable, Sendable {
        case open(Token)
        case close
        case backOff(Token, failures: Int)
        /// The poller's delay changed.
        case wakePoller
        /// A machine keeps no hint history, so a stream that is ready starts
        /// from a poll.
        case pollNow
    }

    private(set) var state: State = .off

    var isLive: Bool {
        if case .live = state { return true }
        return false
    }

    func isCurrent(_ token: Token) -> Bool {
        switch state {
        case .off, .givenUp: false
        case .opening(let current, _), .live(let current), .backingOff(let current, _): current == token
        }
    }

    static func backoff(failures: Int) -> Duration {
        .seconds(min(30.0, pow(2.0, Double(min(max(failures - 1, 0), 5)))))
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (state, event) {
        case (.off, .wanted(let token)), (.off, .changed(let token)), (.givenUp, .changed(let token)):
            state = .opening(token, failures: 0)
            return [.open(token)]
        case (.opening, .wanted), (.live, .wanted), (.backingOff, .wanted), (.givenUp, .wanted), (.off, .unwanted):
            return []
        case (.opening, .changed(let token)), (.backingOff, .changed(let token)):
            state = .opening(token, failures: 0)
            return [.close, .open(token)]
        case (.live, .changed(let token)):
            state = .opening(token, failures: 0)
            return [.close, .wakePoller, .open(token)]
        case (.opening, .unwanted), (.backingOff, .unwanted), (.givenUp, .unwanted):
            state = .off
            return [.close]
        case (.live, .unwanted):
            state = .off
            return [.close, .wakePoller]
        case (.opening(let current, _), .ready(let token)), (.live(let current), .ready(let token)):
            guard token == current else { return [] }
            state = .live(token)
            return [.pollNow]
        case (.opening(let current, let failures), .lost(let token)):
            guard token == current else { return [] }
            state = .backingOff(token, failures: failures + 1)
            return [.backOff(token, failures: failures + 1)]
        case (.live(let current), .lost(let token)):
            guard token == current else { return [] }
            state = .backingOff(token, failures: 1)
            return [.wakePoller, .backOff(token, failures: 1)]
        case (.backingOff(let current, let failures), .retried(let token)):
            guard token == current else { return [] }
            state = .opening(token, failures: failures)
            return [.open(token)]
        case (.opening(let current, _), .gaveUp(let token)), (.backingOff(let current, _), .gaveUp(let token)):
            guard token == current else { return [] }
            state = .givenUp
            return []
        case (.live(let current), .gaveUp(let token)):
            guard token == current else { return [] }
            state = .givenUp
            return [.wakePoller]
        case (.opening(let current, _), .retried(let token)), (.live(let current), .retried(let token)),
             (.backingOff(let current, _), .ready(let token)), (.backingOff(let current, _), .lost(let token)):
            guard token == current else { return [] }
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []
        // No stream is out, so these are from one that was closed.
        case (.off, .ready), (.off, .lost), (.off, .retried), (.off, .gaveUp),
             (.givenUp, .ready), (.givenUp, .lost), (.givenUp, .retried), (.givenUp, .gaveUp):
            return []
        }
    }
}

/// Which workspaces a machine was asked about because a chat named one its
/// list doesn't hold.
struct AidenInboxWorkspaceLookups: Equatable, Sendable {
    enum Lookup: Equatable, Sendable {
        /// The machine couldn't say, this many times.
        case failing(Int)
        /// Asking again would get the same answer.
        case settled
    }

    enum Outcome: Equatable, Sendable {
        /// The list was read, or the machine refused to give it.
        case answered
        case unavailable
    }

    private(set) var lookups: [String: Lookup] = [:]

    func unanswered(_ ids: Set<String>) -> Set<String> {
        ids.filter { lookups[$0] != .settled }
    }

    mutating func record(_ outcome: Outcome, for ids: Set<String>) {
        for id in ids {
            switch (lookups[id], outcome) {
            case (.settled, _):
                break
            case (nil, .answered), (.failing, .answered):
                lookups[id] = .settled
            case (nil, .unavailable):
                lookups[id] = Self.failed(1)
            case (.failing(let times), .unavailable):
                lookups[id] = Self.failed(times + 1)
            }
        }
    }

    private static func failed(_ times: Int) -> Lookup {
        times < AidenInboxPollPolicy.workspaceReadLimit ? .failing(times) : .settled
    }
}

/// An Inbox banner, and the machine whose model holds it.
struct AidenInboxMachineNotice: Equatable {
    let instanceId: String
    let notice: AidenInboxNotice
}

extension AidenUnifiedInboxStore {
    /// The app's store, on the coordinator's machines and saved chats.
    convenience init(coordinator: AidenRemoteCoordinator) {
        self.init(
            hosts: coordinator.hosts,
            preferences: .shared,
            cache: coordinator.chatCache,
            clock: ContinuousClock()
        )
    }
}

/// `any Clock<Duration>` can sleep, but can't compare two of its own instants, so
/// this keeps the clock's instant type inside.
private struct Timing {
    let sleep: @Sendable (Duration) async throws -> Void
    /// Starts a stopwatch.
    let mark: @MainActor () -> @MainActor () -> Duration

    init<C: Clock>(_ clock: C) where C.Duration == Duration {
        sleep = { try await clock.sleep(for: $0) }
        mark = {
            let start = clock.now
            return { start.duration(to: clock.now) }
        }
    }
}

private struct Lease: Equatable {
    let deviceId: String
    let hostGeneration: Int
}

/// What the store keeps for one pairing of a machine, polling or not.
@MainActor
private final class Machine {
    let lease: Lease
    let model: AidenHomeModel
    var fetchedAt: Date?
    var savedWorkspaceNames: [String: String] = [:]
    /// Reads back what this phone saved, once, when the machine is first seen.
    var savedRows: Task<Void, Never>?
    var workspaceLookups = AidenInboxWorkspaceLookups()
    /// Read with each poll; the poll's `settle()` brings them to the Inbox.
    var bots: [AidenBotSummary] = []
    var botsETag: String?
    /// The first read of its Bots has landed or failed.
    var hasAnsweredForBots = false

    init(lease: Lease, model: AidenHomeModel) {
        self.lease = lease
        self.model = model
    }
}

/// One machine's polling since `start()`.
@MainActor
private final class Poller {
    var failures = 0
    var jitter = 0.0
    /// Only a cold start walks pages, and it isn't over until a walk lands.
    var hasWalked = false
    var isConnected: Bool
    var readsChatList: Bool
    var readsBots: Bool
    var hasInboxEvents: Bool
    var connectionGeneration: Int
    var workspacesHinted = false
    var cycle = AidenInboxPollMachine()
    var hints = AidenInboxHintMachine()
    var nap: Task<Void, Never>?
    /// Nil until the first poll, so that one is due at once.
    var sinceLastPoll: (@MainActor () -> Duration)?

    init(
        isConnected: Bool,
        readsChatList: Bool,
        readsBots: Bool,
        hasInboxEvents: Bool,
        connectionGeneration: Int
    ) {
        self.isConnected = isConnected
        self.readsChatList = readsChatList
        self.readsBots = readsBots
        self.hasInboxEvents = hasInboxEvents
        self.connectionGeneration = connectionGeneration
    }

    func startCycle(timing: Timing, jitter: Double) {
        sinceLastPoll = timing.mark()
        self.jitter = jitter
    }
}

private struct MachineReading {
    let connection: AidenHostConnection
    /// Read here so a rename or a new last-connected time wakes the store.
    let installation: AidenInstallation
    let machine: Machine?
    let chats: [AidenChatSummary]
    let workspaceNames: [String: String]
    let isConnected: Bool
    let connectionGeneration: Int
    let hasInboxEvents: Bool
    let isOnline: Bool
    let isOffline: Bool
    let isReconnecting: Bool
    let isBlocked: Bool
    let isHidden: Bool
    let supportsReadState: Bool
    let supportsTriage: Bool
    let bots: [AidenBotSummary]
    let isWaitingForBots: Bool
    let loadState: AidenHomeModel.ChatListLoadState
    let pagination: AidenHomeModel.PaginationState
    let hasMoreChats: Bool
    let notice: AidenInboxNotice?

    /// A failure from a machine that's gone says nothing `isOffline` doesn't.
    var read: AidenInboxMachineRead {
        var failure: String?
        if case .failed(let message) = loadState, !isOffline { failure = message }
        return AidenInboxMachineRead(
            presentation: .of(
                hasContent: !chats.isEmpty,
                hasSettled: loadState == .loaded,
                failed: isOffline || failure != nil
            ),
            failure: failure
        )
    }
}

private extension AidenInboxMoreChats {
    /// A machine that isn't connected can't be read, so it has no page to offer.
    static func make(_ machines: [MachineReading]) -> Self {
        let reachable = machines.filter(\.isConnected)
        if reachable.contains(where: { $0.pagination == .loading }) { return .loading }
        for machine in reachable {
            if case .failed(let message) = machine.pagination { return .failed(message) }
        }
        return reachable.contains { $0.hasMoreChats && $0.loadState == .loaded } ? .available : .none
    }
}

private struct InboxInputs: Equatable {
    let snapshots: [String: AidenHostInboxSnapshot]
    let filter: AidenMachineFilter
    let hiddenMachines: Set<String>
    let openChat: AidenHostObjectID?
    let searchText: String
    let showsAllEarlier: Bool
    let clockReadings: Int
}

extension AidenHostConnection {
    /// A machine the Inbox shows nothing of: revoked, waiting to be purged, or
    /// needing to be paired again (a missing credential ends there too). Search
    /// reads the same, so what leaves the Inbox leaves Search.
    var isBlockedFromInbox: Bool {
        isRevoked || isPurgePending || connectionState == .needsPairing
    }
}
