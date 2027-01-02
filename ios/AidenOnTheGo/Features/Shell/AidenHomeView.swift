import SwiftUI

/// Reads every live machine's routine feed for Home, through the reader the
/// notifier shares, all machines at once. Machines the Inbox hides, and
/// machines that don't serve `bot-proactive-v1`, are skipped. Returns how
/// each machine's read went.
@MainActor
enum AidenHomeFeedRefresh {
    static func run(
        coordinator: AidenRemoteCoordinator,
        hiddenMachines: Set<String>,
        reader: AidenBotRoutineFeedReader? = nil,
        force: Bool = false
    ) async -> [String: AidenBotRoutineFeedReader.Outcome] {
        let reader = reader ?? .shared
        let snapshotCache = coordinator.readSnapshotCache
        // Hydrate saved routine digest rows even for machines still connecting,
        // so cold launch renders "From your Bots" without a loading skeleton.
        for connection in coordinator.hosts.ordered
        where !connection.isRevoked && !hiddenMachines.contains(connection.instanceId) {
            let instanceId = connection.instanceId
            let grants = AidenBotRoutineNotifier.audienceGrants(
                installation: coordinator.botInstallation(on: instanceId),
                server: coordinator.botServer(on: instanceId)
            )
            await reader.hydrateFromDisk(
                instanceId: instanceId,
                deviceId: connection.installation.deviceId,
                grants: grants,
                cache: snapshotCache
            )
        }
        var outcomes: [String: AidenBotRoutineFeedReader.Outcome] = [:]
        await withTaskGroup(of: (String, AidenBotRoutineFeedReader.Outcome).self) { group in
            for connection in coordinator.hosts.ordered
            where !connection.isRevoked && connection.connectionState == .connected
                && !hiddenMachines.contains(connection.instanceId)
            {
                let instanceId = connection.instanceId
                let deviceId = connection.installation.deviceId
                guard
                    AidenBotHostFeature.isAdvertised(
                        AidenBotHostFeature.proactive,
                        by: coordinator.knownServerFeatures(of: instanceId)
                    ),
                    let context = try? coordinator.ownerContext(for: instanceId),
                    let client = try? coordinator.remoteClient(for: context)
                else {
                    outcomes[instanceId] = .skipped
                    continue
                }
                let grants = AidenBotRoutineNotifier.audienceGrants(
                    installation: coordinator.botInstallation(on: instanceId),
                    server: coordinator.botServer(on: instanceId)
                )
                group.addTask { @MainActor in
                    let outcome = await reader.refreshIfStale(
                        instanceId: instanceId,
                        deviceId: deviceId,
                        cache: snapshotCache,
                        transport: client,
                        grants: grants,
                        force: force
                    ) {
                        coordinator.isLive(context) && coordinator.botConnectionState(on: instanceId) == .connected
                    }
                    return (instanceId, outcome)
                }
            }
            for await (instanceId, outcome) in group { outcomes[instanceId] = outcome }
        }
        return outcomes
    }
}

/// How Home's feed reads went, kept by the shell so a pull to refresh and the
/// card share them. A machine with no outcome yet is still being read.
@MainActor
@Observable
final class AidenHomeFeedModel {
    /// How often an open Home reads again.
    static let interval: Duration = .seconds(60)

    let reader: AidenBotRoutineFeedReader
    private(set) var outcomes: [String: AidenBotRoutineFeedReader.Outcome] = [:]
    /// Waits out an interval; a test steps it by hand.
    @ObservationIgnored private let sleep: @Sendable (Duration) async throws -> Void

    init(
        reader: AidenBotRoutineFeedReader? = nil,
        sleep: @escaping @Sendable (Duration) async throws -> Void = { try await Task.sleep(for: $0) }
    ) {
        self.reader = reader ?? .shared
        self.sleep = sleep
    }

    func refresh(coordinator: AidenRemoteCoordinator, hiddenMachines: Set<String>, force: Bool = false) async {
        let results = await AidenHomeFeedRefresh.run(
            coordinator: coordinator, hiddenMachines: hiddenMachines, reader: reader, force: force
        )
        guard !Task.isCancelled else { return }
        outcomes.merge(results) { $1 }
    }

    /// Drops what's known about machines Home no longer shows, so one that
    /// comes back is read afresh rather than shown as read.
    func keep(only machines: Set<String>) {
        let kept = outcomes.filter { machines.contains($0.key) }
        if kept.count != outcomes.count { outcomes = kept }
    }

    /// Reads now, then again every `interval` while Home is on screen.
    func keepReading(coordinator: AidenRemoteCoordinator, hiddenMachines: Set<String>) async {
        await repeatEveryInterval { [weak self] in
            await self?.refresh(coordinator: coordinator, hiddenMachines: hiddenMachines)
        }
    }

    /// Runs `read` now and again after every `interval`, until cancelled.
    func repeatEveryInterval(_ read: @MainActor () async -> Void) async {
        while !Task.isCancelled {
            await read()
            do { try await sleep(Self.interval) } catch { return }
        }
    }
}

/// The Bots Home can show: every unblocked machine the Inbox shows, online
/// or not. An offline machine's Bots are the ones it last listed.
enum AidenHomeBots {
    static func entries(
        snapshots: [String: AidenHostInboxSnapshot],
        hiddenMachines: Set<String>
    ) -> [AidenHomeDigest.BotEntry] {
        snapshots.values
            .filter { !$0.isBlocked && !hiddenMachines.contains($0.instanceId) }
            .sorted { $0.instanceId < $1.instanceId }
            .flatMap { snapshot in
                snapshot.bots.map { AidenHomeDigest.BotEntry(instanceId: snapshot.instanceId, bot: $0) }
            }
    }

    static func route(_ entry: AidenHomeDigest.BotEntry, snapshots: [String: AidenHostInboxSnapshot]) -> AidenAppRoute?
    {
        guard let snapshot = snapshots[entry.instanceId] else { return nil }
        return .bot(
            AidenHostObjectID(instanceId: entry.instanceId, deviceId: snapshot.deviceId, objectId: entry.bot.id))
    }

    /// Every paired machine as Home's Bots see it.
    @MainActor
    static func machines(
        coordinator: AidenRemoteCoordinator,
        snapshots: [String: AidenHostInboxSnapshot],
        hiddenMachines: Set<String>
    ) -> [AidenHomeBotsState.Machine] {
        coordinator.hosts.ordered.filter { !$0.isRevoked }.map { connection in
            AidenHomeBotsState.Machine(
                readsBots: connection.installation.hasNegotiatedAccess(to: .botRead),
                isHidden: hiddenMachines.contains(connection.instanceId),
                isBlocked: snapshots[connection.instanceId]?.isBlocked ?? false,
                isOnline: connection.isKnownOnline,
                isOffline: connection.isKnownOffline,
                answered: snapshots[connection.instanceId]?.fetchedAt != nil
            )
        }
    }
}

/// What Home's feed reading restarts on: the machines it shows, and which of
/// them are connected now.
struct AidenHomeFeedKey: Equatable {
    var shown: Set<String>
    var connected: Set<String>
}

/// The top of Home: the greeting, the Bots as sprites, and "From your Bots".
/// List content, so the screen it sits on keeps its own list below.
struct AidenHomeHeader: View {
    let coordinator: AidenRemoteCoordinator
    let store: AidenUnifiedInboxStore
    let feedModel: AidenHomeFeedModel
    let onOpen: (AidenAppRoute) -> Void
    /// The Bots tab, where a Bot is made and every Bot is listed.
    let onOpenBots: () -> Void
    /// "See all": Catch Up when something waits, else every Bot.
    let onSeeAll: () -> Void

    @AppStorage(AidenHomeName.defaultsKey) private var localName = ""
    @AppStorage(AidenHomeVisit.defaultsKey) private var lastVisit: Double = 0
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    /// The visit before this one, read once as Home appears, so "while you
    /// were away" holds while the person reads.
    @State private var previousVisit: Date?

    var body: some View {
        let hidden = store.hiddenMachines
        let bots = AidenHomeBots.entries(snapshots: store.snapshots, hiddenMachines: hidden)
        let machines = AidenHomeBots.machines(
            coordinator: coordinator, snapshots: store.snapshots, hiddenMachines: hidden)
        let state = AidenHomeBotsState.make(hasBots: !bots.isEmpty, machines: machines)
        let shown = Set(bots.map(\.instanceId))
        let reader = feedModel.reader
        let feed = shown.sorted().flatMap { instanceId in
            reader.notifications(for: instanceId, grants: grants(on: instanceId))
                .map { AidenHomeDigest.FeedEntry(instanceId: instanceId, notification: $0) }
        }
        let digest = AidenHomeDigest.make(
            bots: bots, feed: feed, since: Date.now.addingTimeInterval(-AidenHomeDigest.newsWindow)
        )
        let feedMachines = shown.sorted().map { instanceId in
            let connection = coordinator.hosts.connection(for: instanceId)
            return AidenHomeFeedState.Machine(
                id: instanceId,
                isConnected: connection?.connectionState == .connected,
                isOffline: connection.map { $0.isKnownOffline || $0.isRevoked } ?? true
            )
        }
        let feedState = AidenHomeFeedState.make(
            hasRows: !digest.rows.isEmpty,
            machines: feedMachines,
            outcomes: feedModel.outcomes,
            hasRead: { reader.hasFullRead($0) }
        )
        // Read again when a machine connects, not only on the next pass.
        let readable = AidenHomeFeedKey(shown: shown, connected: Set(feedMachines.filter(\.isConnected).map(\.id)))
        Section {
            greeting(away: digest.hasNewSince(previousVisit))
                .listRowBackground(Color.clear)
                .listRowSeparator(.hidden)
            botsArea(state: state, entries: bots, machines: machines)
                .listRowBackground(Color.clear)
                .listRowSeparator(.hidden)
        }
        .aidenTabTask(id: readable) {
            feedModel.keep(only: shown)
            guard !shown.isEmpty else { return }
            await feedModel.keepReading(coordinator: coordinator, hiddenMachines: hidden)
        }
        .aidenOnTabShown {
            if previousVisit == nil, lastVisit > 0 { previousVisit = Date(timeIntervalSince1970: lastVisit) }
            lastVisit = Date.now.timeIntervalSince1970
        }
        if !bots.isEmpty {
            digestSection(digest, state: feedState)
        }
    }

    private func grants(on instanceId: String) -> Set<AidenRemoteCapability> {
        AidenBotRoutineNotifier.audienceGrants(
            installation: coordinator.botInstallation(on: instanceId),
            server: coordinator.botServer(on: instanceId)
        )
    }

    private func greeting(away: Bool) -> some View {
        TimelineView(.everyMinute) { context in
            VStack(alignment: .leading, spacing: AidenSpacing.xs) {
                Text(AidenGreeting.make(date: context.date, name: AidenHomeName.resolve(host: nil, local: localName)))
                    .aidenType(.statHero)
                    .foregroundStyle(palette.foreground)
                    // With the nav bar's title gone at Home, the greeting is
                    // the screen's heading for the rotor.
                    .accessibilityAddTraits(.isHeader)
                    .accessibilityIdentifier("home.greeting")
                if away {
                    Text("Your Bots worked while you were away")
                        .aidenType(.rowValue)
                        .foregroundStyle(palette.secondary)
                        .accessibilityIdentifier("home.greeting.away")
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    @ViewBuilder
    private func botsArea(
        state: AidenHomeBotsState,
        entries: [AidenHomeDigest.BotEntry],
        machines: [AidenHomeBotsState.Machine]
    ) -> some View {
        switch state {
        case .bots:
            VStack(alignment: .leading, spacing: AidenSpacing.s) {
                spriteRow(AidenHomeBotRoster.sprites(entries))
                if AidenHomeBotsState.isAllOffline(machines) {
                    offlineNote("Your computer is offline. These are your Bots as it last listed them.")
                }
            }
        case .loading:
            spriteSkeleton
        case .noBots:
            Button(action: onOpenBots) {
                Label("Make your first Bot", systemImage: "plus.circle")
                    .aidenType(.rowTitle)
                    .frame(minHeight: 44)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .foregroundStyle(palette.accent)
            .accessibilityHint("Opens Bots.")
            .accessibilityIdentifier("home.bots.first")
        case .offline:
            offlineNote("Your computer is offline. Your Bots show here when it's back.")
        case .none:
            EmptyView()
        }
    }

    private func offlineNote(_ text: LocalizedStringKey) -> some View {
        Label(text, systemImage: "wifi.slash")
            .aidenType(.footnote)
            .foregroundStyle(palette.secondary)
            .accessibilityIdentifier("home.bots.offline")
    }

    private var spriteSkeleton: some View {
        HStack(spacing: AidenSpacing.l) {
            ForEach(0..<3, id: \.self) { _ in
                AidenBotSkeletonBlock(width: 56, height: 56, radius: 28, reduceMotion: reduceMotion)
                    .frame(minWidth: 64)
            }
            Spacer(minLength: 0)
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Text("Loading your Bots"))
        .accessibilityIdentifier("home.bots.loading")
    }

    private func spriteRow(_ entries: [AidenHomeDigest.BotEntry]) -> some View {
        HStack(alignment: .top, spacing: AidenSpacing.l) {
            ForEach(entries, id: \.bot.id) { entry in
                let isOnline = store.snapshots[entry.instanceId]?.isOnline ?? false
                Button {
                    if let route = AidenHomeBots.route(entry, snapshots: store.snapshots) { onOpen(route) }
                } label: {
                    VStack(spacing: AidenSpacing.xs) {
                        AidenBotCanonicalAvatarView(
                            coordinator: coordinator,
                            machine: entry.instanceId,
                            botID: entry.bot.id,
                            avatar: entry.bot.avatar,
                            name: entry.bot.name,
                            size: 56,
                            working: isOnline && AidenBotAttention.isRunning(entry.bot)
                        )
                        .opacity(isOnline ? 1 : 0.5)
                        Text(entry.bot.name)
                            .aidenType(.statCaption)
                            .foregroundStyle(palette.secondary)
                            .lineLimit(1)
                    }
                    .frame(minWidth: 64, minHeight: 44)
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel(entry.bot.name)
                .accessibilityValue(
                    isOnline ? AidenBotAttention.reason(entry.bot) ?? "" : String(localized: "Offline")
                )
                .accessibilityHint("Opens the Bot.")
                .accessibilityIdentifier("home.bot")
            }
            Spacer(minLength: 0)
        }
    }

    @ViewBuilder
    private func digestSection(_ digest: AidenHomeDigest, state: AidenHomeFeedState) -> some View {
        Section {
            switch state {
            case .rows:
                EmptyView()
            case .loading:
                AidenChatListSkeleton(rowCount: 2, accessibilityText: "Loading news from your Bots")
                    .listRowInsets(EdgeInsets())
                    .listRowBackground(Color.clear)
                    .accessibilityIdentifier("home.digest.loading")
            case .failed:
                Text("Couldn't get news from your Bots. Pull down to try again.")
                    .aidenType(.rowValue)
                    .foregroundStyle(palette.secondary)
                    .listRowBackground(Color.clear)
                    .accessibilityIdentifier("home.digest.failed")
            case .offline:
                Text("Your computer is offline. News from your Bots shows up once it’s back.")
                    .aidenType(.rowValue)
                    .foregroundStyle(palette.secondary)
                    .listRowBackground(Color.clear)
                    .accessibilityIdentifier("home.digest.offline")
            case .partial:
                Text("Nothing new from the computers that answered. Pull down to try the others.")
                    .aidenType(.rowValue)
                    .foregroundStyle(palette.secondary)
                    .listRowBackground(Color.clear)
                    .accessibilityIdentifier("home.digest.partial")
            case .quiet:
                Text("Nothing new from your Bots today.")
                    .aidenType(.rowValue)
                    .foregroundStyle(palette.secondary)
                    .listRowBackground(Color.clear)
                    .accessibilityIdentifier("home.digest.empty")
            }
            ForEach(digest.rows) { row in
                Button {
                    let entry = AidenHomeDigest.BotEntry(instanceId: row.instanceId, bot: row.bot)
                    if let route = AidenHomeBots.route(entry, snapshots: store.snapshots) { onOpen(route) }
                } label: {
                    AidenHomeDigestRow(coordinator: coordinator, row: row)
                }
                .buttonStyle(.plain)
                .listRowBackground(Color.clear)
                .accessibilityIdentifier("home.digest.row")
            }
        } header: {
            HStack {
                Text("From your Bots")
                    .aidenType(.sectionCaption)
                    .foregroundStyle(palette.secondary)
                    .accessibilityAddTraits(.isHeader)
                Spacer()
                if digest.hasMore {
                    Button("See all", action: onSeeAll)
                        .aidenType(.sectionCaption)
                        .frame(minHeight: 44)
                        .accessibilityIdentifier("home.digest.seeAll")
                }
            }
            .textCase(nil)
        }
    }
}

/// When the person last opened Home, kept on this device only.
enum AidenHomeVisit {
    static let defaultsKey = "aiden.home.lastVisit"
}

/// One "From your Bots" row: the Bot's sprite, its name and news, and a chip
/// when it needs the person, works, or failed. At accessibility text sizes
/// the chip goes under the name instead of squeezing it.
private struct AidenHomeDigestRow: View {
    let coordinator: AidenRemoteCoordinator
    let row: AidenHomeDigest.Row

    @Environment(\.aidenPalette) private var palette
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    var body: some View {
        HStack(alignment: .top, spacing: AidenSpacing.m) {
            AidenBotCanonicalAvatarView(
                coordinator: coordinator,
                machine: row.instanceId,
                botID: row.bot.id,
                avatar: row.bot.avatar,
                name: row.bot.name,
                size: 36,
                working: row.status == .working
            )
            VStack(alignment: .leading, spacing: 2) {
                let nameLayout =
                    dynamicTypeSize.isAccessibilitySize
                    ? AnyLayout(VStackLayout(alignment: .leading, spacing: AidenSpacing.xs))
                    : AnyLayout(HStackLayout(spacing: AidenSpacing.s))
                nameLayout {
                    Text(row.bot.name)
                        .aidenType(.rowTitle)
                        .fontWeight(.semibold)
                        .foregroundStyle(palette.foreground)
                        .lineLimit(dynamicTypeSize.isAccessibilitySize ? 2 : 1)
                    if !dynamicTypeSize.isAccessibilitySize { Spacer(minLength: 0) }
                    chip
                }
                Text(row.title)
                    .aidenType(.rowValue)
                    .foregroundStyle(palette.foreground)
                    .lineLimit(dynamicTypeSize.isAccessibilitySize ? 3 : 1)
                if !row.preview.isEmpty {
                    Text(row.preview)
                        .aidenType(.rowValue)
                        .foregroundStyle(palette.secondary)
                        .lineLimit(2)
                }
            }
        }
        .frame(minHeight: 44)
        .contentShape(Rectangle())
        .accessibilityElement(children: .combine)
        .accessibilityHint("Opens the Bot.")
    }

    @ViewBuilder
    private var chip: some View {
        switch row.status {
        case .needsYou: AidenStatusChip("Needs you", tone: .warning)
        case .working: AidenStatusChip("Working", tone: .accent)
        case .failed: AidenStatusChip("Failed", tone: .danger)
        case .update: EmptyView()
        }
    }
}

/// Where Home's Send can take the person once its chat exists: only while
/// they are still on Home, so a slow send never pulls them off what they
/// moved on to.
struct AidenHomeSendPlace {
    /// True while Home's root is on screen.
    var isOnHome: @MainActor () -> Bool
    var open: @MainActor (AidenHostObjectID) -> Void

    static let stays = AidenHomeSendPlace(isOnHome: { false }, open: { _ in })
}

/// What Home's composer holds, kept by the shell so the words survive the
/// layout rebuilding (a Duo folding or unfolding) and, saved on this device
/// like a chat's draft, a relaunch.
///
/// Send starts a chat at once: the words leave the field, a chat is made on
/// the machine the chip shows, and the chat sends them as soon as it can.
/// Nothing waits on the tap. Until the chat exists the words stay in the
/// saved draft, so a relaunch mid-send finds them back in the field. If no
/// chat can be made, the words come back quietly, ahead of anything typed
/// since, with the reason below the field.
@MainActor
@Observable
final class AidenHomeComposerModel {
    /// Where the draft is kept: a reserved place no paired machine or chat
    /// can name.
    static let draftInstanceId = "aiden.home"
    static let draftChatId = "composer"
    static let lastMachineKey = "aiden.home.lastMachine"
    /// The folder Home's composer last chose on each machine, by machine id.
    static let foldersKey = "aiden.home.folders"

    /// Where the app keeps Home's choices. A demo run keeps its own, so its
    /// picks never reach the person's real ones or the next run.
    static var appDefaults: UserDefaults {
        #if DEBUG
            if AidenDemoScenario.requested(in: ProcessInfo.processInfo.arguments) != nil {
                return AidenDemoHosts.isolatedDefaults()
            }
        #endif
        return .standard
    }

    let session: AidenComposerSession
    /// "Starting a chat on Studio…" while sends are on their way.
    private(set) var status: String?
    /// Why the last Send made no chat, or that it made one the person can
    /// open, until they type or send again.
    private(set) var notice: String?
    /// A chat a Send made while the person was elsewhere: the notice opens it.
    private(set) var readyChat: AidenHostObjectID?
    /// Where a finished Send may take the person. Set by the shell.
    var place: AidenHomeSendPlace = .stays
    /// The folder chosen on each machine, by machine id; a machine missing
    /// here starts a Just chat. Kept on this device.
    private(set) var folders: [String: String] = [:]
    /// The next Send's chat starts in a new worktree of its folder. Off again
    /// once a Send takes it, since each worktree is its own.
    var startsInNewWorktree = false

    @ObservationIgnored private let store: AidenChatDraftStore
    @ObservationIgnored private let defaults: UserDefaults
    @ObservationIgnored private let saveDelay: Duration
    @ObservationIgnored private var storeSession: AidenChatDraftStore.Session?
    @ObservationIgnored private var restoring: Task<Void, Never>?
    @ObservationIgnored private var saving: Task<Void, Never>?
    @ObservationIgnored private var sends: [UUID: Task<Void, Never>] = [:]
    /// The words of sends still on their way, oldest first. They stay in the
    /// saved draft until their chat exists.
    @ObservationIgnored private var inFlight: [(id: UUID, prompt: String)] = []
    /// The newest Send: only it may move the person to its chat.
    @ObservationIgnored private var latestSend: UUID?
    /// Bumped by every edit, so a restore that lands late never overwrites
    /// words typed meanwhile.
    @ObservationIgnored private var edits: UInt64 = 0
    /// Text this model put in the field itself, so the field's change
    /// callback doesn't take it for the person typing (which clears the notice).
    @ObservationIgnored private var ownWrite: String?
    /// The chip as Home last aimed it. A chip showing anything else was picked
    /// by hand, and is left alone.
    @ObservationIgnored private var aimed: (picker: ObjectIdentifier, machine: String?)?

    init(
        store: AidenChatDraftStore = .shared,
        defaults: UserDefaults? = nil,
        saveDelay: Duration = .milliseconds(250),
        voice: (any AidenComposerVoiceCapture)? = nil
    ) {
        session = AidenComposerSession(voice: voice)
        let defaults = defaults ?? Self.appDefaults
        self.store = store
        self.defaults = defaults
        self.saveDelay = saveDelay
        folders = defaults.dictionary(forKey: Self.foldersKey) as? [String: String] ?? [:]
        restoring = Task { [weak self] in await self?.restore() }
    }

    /// The folder chosen on the machine: nil for Just chat.
    func folder(on instanceId: String?) -> String? {
        instanceId.flatMap { folders[$0] }
    }

    /// Chooses where the machine's next chat starts: a folder's id, or nil
    /// for Just chat. Picking any checkout (including re-picking the current
    /// main folder) clears "New worktree".
    func choose(folder workspaceId: String?, on instanceId: String) {
        startsInNewWorktree = false
        guard folders[instanceId] != workspaceId else { return }
        folders[instanceId] = workspaceId
        defaults.set(folders, forKey: Self.foldersKey)
    }

    /// The folder Send uses on the machine: the chosen one while the machine
    /// still lists it, otherwise Just chat.
    func sendFolder(on instanceId: String?, using flow: AidenNewWorkChatFlow) -> AidenWorkspace? {
        guard let id = folder(on: instanceId) else { return nil }
        return flow.homeFolders(on: instanceId).first { $0.id == id }
    }

    /// Finished once the saved draft, if any, is back in the field.
    func restored() async { await restoring?.value }

    /// Finished once the latest edit is saved.
    func saved() async { await saving?.value }

    /// The machine Home last started a chat on.
    var lastMachine: String? { defaults.string(forKey: Self.lastMachineKey) }

    /// How many sends are still on their way.
    var pendingSends: Int { sends.count }

    /// What the saved draft holds: the words of sends still on their way,
    /// then the field.
    private var durableText: String {
        inFlight.reversed().reduce(session.text) { current, send in
            AidenDraftSendReconciliation.failedDraft(submitted: send.prompt, current: current)
        }
    }

    private func restore() async {
        let session = await store.beginSession(instanceId: Self.draftInstanceId, chatId: Self.draftChatId)
        storeSession = session
        let editsBefore = edits
        guard let saved = await store.load(session: session), !saved.isEmpty,
            edits == editsBefore, session == storeSession, self.session.text.isEmpty
        else { return }
        write(saved)
    }

    /// The field changed. The person typing clears the notice; either way
    /// the draft is saved shortly.
    func textChanged() {
        let typed = ownWrite != session.text
        ownWrite = nil
        guard typed else { return }
        edits &+= 1
        if !session.text.isEmpty {
            notice = nil
            readyChat = nil
        }
        scheduleSave()
    }

    /// Puts text in the field on the model's own behalf.
    private func write(_ text: String) {
        ownWrite = text == session.text ? nil : text
        session.text = text
        edits &+= 1
        scheduleSave()
    }

    /// `immediately` skips the typing debounce: once a chat exists on the Mac
    /// its words must leave the saved draft at once, so a kill right after
    /// can't bring them back and start the same chat twice.
    private func scheduleSave(immediately: Bool = false) {
        let text = durableText
        saving?.cancel()
        let delay = immediately ? .zero : saveDelay
        saving = Task { [weak self] in
            if delay > .zero { try? await Task.sleep(for: delay) }
            guard !Task.isCancelled, let self else { return }
            await self.restoring?.value
            guard !Task.isCancelled, let session = self.storeSession, self.durableText == text else { return }
            _ = try? await self.store.save(text, session: session)
        }
    }

    /// The machine Home's chip starts on: the last one Home used while it
    /// can still take a chat, otherwise the picker's own default. A machine
    /// picked by hand stays picked.
    func aim(_ picker: AidenNewWorkPicker) {
        // Dictation in Paired computer mode turns words into text on the
        // computer the chip shows.
        session.macTranscriber = { [weak picker] pcm16 in
            guard let picker else { throw AidenComposerSession.noComputerToTranscribe }
            return try await picker.transcribeSpeech(pcm16)
        }
        let id = ObjectIdentifier(picker)
        let current = picker.target?.instanceId
        if let aimed, aimed.picker == id, aimed.machine != current, picker.canStart { return }
        let last = lastMachine.flatMap { id in picker.machines.first { $0.id == id && $0.canBePicked }?.id }
        if let last, current != last {
            picker.pick(last)
        } else if !picker.canStart {
            picker.startOver(preferring: last, offeringHidden: false)
        }
        aimed = (id, picker.target?.instanceId)
    }

    /// Send: hands the field's words to a new chat on exactly the machine the
    /// chip shows, and empties the field.
    func send(using flow: AidenNewWorkChatFlow) {
        let prompt = session.text
        guard !prompt.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return }
        let picker = flow.homePicker
        if picker.target == nil { aim(picker) }
        guard let target = picker.target else {
            notice = String(localized: "Pair a computer to start a chat.")
            return
        }
        notice = nil
        readyChat = nil
        let name = picker.pickedMachine?.label.name
        // Exactly what the chip shows: a folder the machine no longer lists
        // reads as Just chat there, and goes as one.
        let workspaceId = sendFolder(on: target.instanceId, using: flow)?.id
        let worktree = startsInNewWorktree && flow.homeOffersNewWorktree(in: workspaceId, on: target.instanceId)
        startsInNewWorktree = false
        let id = UUID()
        latestSend = id
        inFlight.append((id, prompt))
        write("")
        sends[id] = Task { [weak self] in
            let outcome = await flow.startChat(sending: prompt, on: target, in: workspaceId, inNewWorktree: worktree)
            self?.finish(id, prompt: prompt, target: target, outcome: outcome)
        }
        updateStatus(machineName: name)
    }

    /// Opens the chat a Send made while the person was elsewhere.
    func openReadyChat() {
        guard let readyChat else { return }
        self.readyChat = nil
        notice = nil
        place.open(readyChat)
    }

    private func finish(_ id: UUID, prompt: String, target: AidenNewWorkTarget, outcome: AidenHomeSendOutcome) {
        sends[id] = nil
        inFlight.removeAll { $0.id == id }
        let isLatest = latestSend == id
        if isLatest { latestSend = nil }
        switch outcome {
        case .started(let chat):
            defaults.set(target.instanceId, forKey: Self.lastMachineKey)
            scheduleSave(immediately: true)
            if isLatest, place.isOnHome() {
                place.open(chat)
            } else {
                readyChat = chat
                notice = String(localized: "Chat started. Tap to open it.")
            }
        case .needsChoice:
            giveBack(prompt)
            notice = String(
                localized: "That computer can’t start a chat on its own yet. Use New chat to choose a workspace.")
        case .failed(let reason):
            giveBack(prompt)
            notice = reason ?? String(localized: "The chat didn’t start. Your words are back in the field.")
        }
        updateStatus(machineName: nil)
    }

    /// The words go back ahead of anything typed since Send.
    private func giveBack(_ prompt: String) {
        readyChat = nil
        write(AidenDraftSendReconciliation.failedDraft(submitted: prompt, current: session.text))
    }

    private func updateStatus(machineName: String?) {
        if sends.isEmpty {
            status = nil
        } else if let machineName {
            status = String(localized: "Starting a chat on \(machineName)…")
        } else if status == nil {
            status = String(localized: "Starting a chat…")
        }
    }
}

/// Home's composer on the shared composer surface. Send starts a chat on the
/// machine the chip shows; a tap on Talk starts a voice chat, and a hold, or
/// the mic beside it, dictates into the field.
struct AidenHomeComposerSlot: View {
    let flow: AidenNewWorkChatFlow
    let model: AidenHomeComposerModel
    /// Revision 72: with it, an empty field offers a Live call in Send's place
    /// while the picked computer is connected and offers one.
    var liveVoice: AidenRemoteCoordinator? = nil
    /// Suppresses keyboard-open reactions when the modal drawer is covering the
    /// screen (for example, while typing in the drawer's Search field).
    var isDrawerOpen: Bool = false
    /// Reports when the composer expands (chips shown or voice recording), so
    /// the unified bottom chrome can coordinate the dock's visibility.
    var onExpandedChange: ((Bool) -> Void)? = nil
    /// Keeps the dock hidden across the workspace-sheet round trip when the
    /// sheet opened from an active composer, preventing a dock flash on dismiss.
    var onSuppressTabBarChange: ((Bool) -> Void)? = nil

    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.accessibilityVoiceOverEnabled) private var voiceOverEnabled
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.aidenTabPresence) private var tabPresence
    /// This composer's own text input is focused (software or hardware keyboard).
    @State private var isComposing = false
    @State private var isOnScreen = false
    @State private var showsEnvironment = false
    /// Restores composer selection when dismissing the workspace picker opened
    /// from an active composer, so picking a folder keeps the user in flow.
    @State private var restoreFocusAfterEnvironment = false
    @State private var placeholderIndex = 0
    @State private var placeholderOpacity: Double = 1
    @State private var live = AidenLiveVoiceLauncher()
    /// Loaded Git worktree lists keyed by `"\(instanceId):\(workspaceId)"`.
    @State private var worktreesByWorkspace: [String: [AidenGitWorktree]] = [:]

    var body: some View {
        let picker = flow.homePicker
        let liveTarget = liveVoice.flatMap { AidenLiveVoiceTarget.picked(by: picker, in: $0) }
        let chipsVisible = showsChips(picker)
        let worktreeTaskKey = worktreeLoadKey(picker, chipsVisible: chipsVisible)

        VStack(alignment: .leading, spacing: AidenSpacing.s) {
            if chipsVisible {
                chipRow(picker)
                    .transition(reduceMotion ? .opacity : .opacity.combined(with: .move(edge: .bottom)))
            }
            AidenComposerSurface(
                session: model.session,
                config: .home(
                    placeholder: AidenHomeComposerPlaceholder.prompt(at: placeholderIndex),
                    placeholderOpacity: placeholderOpacity
                ),
                controls: AidenComposerControls(
                    // Only "no computer to ask" disables these; a machine still
                    // connecting or a chat still being made never does.
                    canSend: model.session.hasContent && hasMachine,
                    sendLabel: String(localized: "Start chat"),
                    micIsEnabled: hasMachine,
                    micLabel: String(localized: "New voice chat"),
                    micHint: String(localized: "Starts a chat you talk to."),
                    idleAction: liveTarget.map(AidenLiveVoiceLauncher.idleAction(for:))
                ),
                onSend: { model.send(using: flow) },
                onStop: nil,
                onToggleVoice: { AidenForegroundIntentRouter.shared.submit(homeAction: .newChatVoice) },
                onIdleAction: liveTarget.flatMap { target in
                    liveVoice.map { coordinator in { live.open(target, coordinator: coordinator) } }
                },
                onFocusChange: { focused in
                    if focused && isDrawerOpen { return }
                    withAnimation(reduceMotion ? nil : .smooth(duration: 0.25)) {
                        isComposing = focused
                    }
                },
                accessory: { statusAccessory(picker) }
            )
            // A container of its own, so the status and notice keep their own
            // identifiers instead of taking this one.
            .accessibilityElement(children: .contain)
            .accessibilityIdentifier("home.composer")
        }
        .aidenLiveVoiceCover(live)
        .task(id: liveTarget) {
            if let liveVoice { live.openDemoOnLaunch(liveTarget, coordinator: liveVoice) }
        }
        .task(id: worktreeTaskKey) {
            await loadGitWorktreesIfNeeded(for: picker, chipsVisible: chipsVisible)
        }
        .task(id: shouldCyclePlaceholder) {
            if placeholderOpacity < 1 {
                withAnimation(reduceMotion ? nil : .easeOut(duration: 0.22)) {
                    placeholderOpacity = 1
                }
            }
            guard shouldCyclePlaceholder else { return }
            while !Task.isCancelled {
                try? await Task.sleep(for: .seconds(3.6))
                guard !Task.isCancelled else { return }
                withAnimation(.easeInOut(duration: 0.35)) {
                    placeholderOpacity = 0
                }
                try? await Task.sleep(for: .milliseconds(360))
                guard !Task.isCancelled else { return }
                placeholderIndex = (placeholderIndex + 1) % AidenHomeComposerPlaceholder.prompts.count
                withAnimation(.easeInOut(duration: 0.40)) {
                    placeholderOpacity = 1
                }
            }
        }
        .animation(reduceMotion ? nil : .smooth(duration: 0.26), value: chipsVisible)
        .onChange(of: model.session.text) { model.textChanged() }
        .onAppear {
            isOnScreen = true
            model.aim(picker)
            onExpandedChange?(isActivelyComposing)
            onSuppressTabBarChange?(suppressesTabBar)
        }
        .onDisappear {
            isOnScreen = false
            isComposing = false
            restoreFocusAfterEnvironment = false
            onExpandedChange?(false)
            onSuppressTabBarChange?(false)
        }
        .onChange(of: isActivelyComposing) { _, isActive in
            onExpandedChange?(isActive)
        }
        .onChange(of: suppressesTabBar) { _, suppressed in
            onSuppressTabBarChange?(suppressed)
        }
        .onChange(of: isDrawerOpen) { _, drawerOpen in
            if drawerOpen && isComposing {
                withAnimation(reduceMotion ? nil : .smooth(duration: 0.26)) {
                    isComposing = false
                }
            }
        }
        .onChange(of: picker.machines(includingHidden: false).map(\.id)) { model.aim(picker) }
        .sheet(
            isPresented: $showsEnvironment,
            onDismiss: {
                let shouldRestore = restoreFocusAfterEnvironment
                restoreFocusAfterEnvironment = false
                guard shouldRestore, tabPresence.isShowing, isOnScreen, !isDrawerOpen else { return }
                model.session.raiseKeyboard()
            },
            content: {
                AidenHomeEnvironmentSheet(
                    flow: flow,
                    model: model,
                    picker: picker,
                    worktreesByWorkspace: $worktreesByWorkspace
                )
            }
        )
    }

    private var suppressesTabBar: Bool {
        showsEnvironment && restoreFocusAfterEnvironment
    }

    private var shouldCyclePlaceholder: Bool {
        hasMachine
            && isOnScreen
            && scenePhase == .active
            && !voiceOverEnabled
            && !isComposing
            && !showsEnvironment
            && !model.session.hasContent
            && !model.session.isRecording
            && !reduceMotion
            && tabPresence.isShowing
    }

    private var hasMachine: Bool { !flow.homePicker.machines(includingHidden: false).isEmpty }

    private var isActivelyComposing: Bool {
        hasMachine && (isComposing || showsEnvironment || model.session.isRecording)
    }

    /// Floating workspace and worktree pills appear only while the composer is
    /// selected (or while its workspace picker sheet is open from it).
    private func showsChips(_ picker: AidenNewWorkPicker) -> Bool {
        guard hasMachine else { return false }
        return isComposing || showsEnvironment
    }

    private func worktreeCacheKey(instanceId: String, workspaceId: String) -> String {
        "\(instanceId):\(workspaceId)"
    }

    private func worktreeLoadKey(_ picker: AidenNewWorkPicker, chipsVisible: Bool) -> String? {
        guard chipsVisible,
            let instanceId = picker.target?.instanceId,
            let folder = model.sendFolder(on: instanceId, using: flow)
        else { return nil }
        let offersNew = flow.homeOffersNewWorktree(in: folder.id, on: instanceId)
        guard AidenHomeWorktreeOptions.isGitWorkspace(folder, offersNewWorktree: offersNew) else { return nil }
        return worktreeCacheKey(instanceId: instanceId, workspaceId: folder.id)
    }

    private func loadGitWorktreesIfNeeded(for picker: AidenNewWorkPicker, chipsVisible: Bool) async {
        guard chipsVisible,
            let instanceId = picker.target?.instanceId,
            let folder = model.sendFolder(on: instanceId, using: flow)
        else { return }
        let cacheKey = worktreeCacheKey(instanceId: instanceId, workspaceId: folder.id)
        guard worktreesByWorkspace[cacheKey] == nil else { return }
        let offersNew = flow.homeOffersNewWorktree(in: folder.id, on: instanceId)
        guard AidenHomeWorktreeOptions.isGitWorkspace(folder, offersNewWorktree: offersNew) else { return }
        guard let list = await flow.homeGitWorktrees(for: folder.id, on: instanceId), !Task.isCancelled else { return }
        worktreesByWorkspace[cacheKey] = list
        for item in list {
            worktreesByWorkspace[worktreeCacheKey(instanceId: instanceId, workspaceId: item.id)] = list
        }
    }

    @ViewBuilder
    private func statusAccessory(_ picker: AidenNewWorkPicker) -> some View {
        let line = model.notice ?? model.status
        if picker.refusalMessage != nil || line != nil {
            VStack(alignment: .leading, spacing: AidenSpacing.xs) {
                if let refusal = picker.refusalMessage {
                    Text(refusal)
                        .font(.caption)
                        .foregroundStyle(palette.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
                if model.readyChat != nil, let line {
                    Button(action: model.openReadyChat) {
                        Text(line)
                            .aidenType(.footnote)
                            .foregroundStyle(palette.secondary)
                            .fixedSize(horizontal: false, vertical: true)
                            .frame(minHeight: 44, alignment: .leading)
                    }
                    .buttonStyle(.plain)
                    .accessibilityHint("Opens the chat.")
                    .accessibilityIdentifier("home.composer.ready")
                } else if let line {
                    Text(line)
                        .aidenType(.footnote)
                        .foregroundStyle(palette.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                        .accessibilityIdentifier(model.notice != nil ? "home.composer.notice" : "home.composer.status")
                }
            }
        }
    }

    private func chipRow(_ picker: AidenNewWorkPicker) -> some View {
        let instanceId = picker.target?.instanceId
        let folders = flow.homeFolders(on: instanceId)
        let folder = model.sendFolder(on: instanceId, using: flow)
        let remoteWorktrees = instanceId.flatMap { inst in
            folder.flatMap { worktreesByWorkspace[worktreeCacheKey(instanceId: inst, workspaceId: $0.id)] }
        }
        let worktreeOptions = folder.flatMap { selected in
            AidenHomeWorktreeOptions.resolve(
                selected: selected,
                folders: folders,
                remoteWorktrees: remoteWorktrees,
                offersNewWorktree: { flow.homeOffersNewWorktree(in: $0, on: instanceId) },
                startsInNewWorktree: model.startsInNewWorktree
            )
        }
        return Group {
            if dynamicTypeSize.isAccessibilitySize {
                VStack(alignment: .leading, spacing: AidenSpacing.xs) {
                    environmentChip(picker, folder: folder, worktreeOptions: worktreeOptions)
                    if let worktreeOptions, let instanceId {
                        worktreeChip(worktreeOptions, instanceId: instanceId)
                    }
                }
            } else {
                HStack(spacing: AidenSpacing.s) {
                    environmentChip(picker, folder: folder, worktreeOptions: worktreeOptions)
                    if let worktreeOptions, let instanceId {
                        worktreeChip(worktreeOptions, instanceId: instanceId)
                    }
                }
            }
        }
    }

    private func environmentChip(
        _ picker: AidenNewWorkPicker,
        folder: AidenWorkspace?,
        worktreeOptions: AidenHomeWorktreeOptions?
    ) -> some View {
        let place = worktreeOptions?.workspacePillTitle ?? folder?.name ?? AidenHomeEnvironmentCopy.justChat
        let title =
            picker.showsPicker
            ? picker.pickedMachine.map { "\($0.label.name) · \(place)" } ?? place
            : place
        return Button {
            restoreFocusAfterEnvironment = isComposing
            showsEnvironment = true
        } label: {
            AidenHomeChipLabel(
                systemImage: folder == nil ? "bubble.left" : "folder",
                title: title,
                isOn: folder != nil,
                showsDisclosure: true
            )
        }
        .buttonStyle(.plain)
        .frame(minHeight: 44)
        .contentShape(Rectangle())
        .accessibilityLabel(Text(AidenHomeEnvironmentCopy.title))
        .accessibilityValue(Text(title))
        .accessibilityHint(
            Text(
                picker.showsPicker
                    ? "Chooses the computer and folder this chat starts in."
                    : "Chooses the folder this chat starts in.")
        )
        .accessibilityIdentifier("home.composer.environment")
    }

    private func worktreeChip(_ options: AidenHomeWorktreeOptions, instanceId: String) -> some View {
        Menu {
            Section(String(localized: "Worktree")) {
                if let primary = options.primary {
                    Button {
                        model.choose(folder: primary.id, on: instanceId)
                    } label: {
                        let subtitle = primary.branch.isEmpty ? String(localized: "Main checkout") : primary.branch
                        if !options.startsInNewWorktree && options.selectedId == primary.id {
                            Label("\(primary.name) (\(subtitle))", systemImage: "checkmark")
                        } else {
                            Label("\(primary.name) (\(subtitle))", systemImage: "folder")
                        }
                    }
                }
                ForEach(options.existingWorktrees) { worktree in
                    Button {
                        model.choose(folder: worktree.id, on: instanceId)
                    } label: {
                        let label =
                            worktree.branch.isEmpty
                            ? worktree.name
                            : "\(worktree.name) · \(worktree.branch)"
                        if !options.startsInNewWorktree && options.selectedId == worktree.id {
                            Label(label, systemImage: "checkmark")
                        } else {
                            Label(label, systemImage: "arrow.triangle.branch")
                        }
                    }
                }
            }
            if options.canCreateNewWorktree {
                Divider()
                Button {
                    if let primaryId = options.primary?.id {
                        model.choose(folder: primaryId, on: instanceId)
                    }
                    model.startsInNewWorktree = true
                } label: {
                    if options.startsInNewWorktree {
                        Label(AidenNewWorktreeCopy.toggle, systemImage: "checkmark")
                    } else {
                        Label(AidenNewWorktreeCopy.toggle, systemImage: "plus")
                    }
                }
            }
        } label: {
            AidenHomeChipLabel(
                systemImage: options.startsInNewWorktree ? "plus.circle.fill" : "arrow.triangle.branch",
                title: options.pillTitle,
                isOn: options.isHighlighted,
                showsDisclosure: true
            )
        }
        .buttonStyle(.plain)
        .frame(minHeight: 44)
        .contentShape(Rectangle())
        .accessibilityLabel(Text(String(localized: "Worktree")))
        .accessibilityValue(Text(options.pillTitle))
        .accessibilityHint(Text(String(localized: "Chooses an existing worktree or starts this chat in a new one.")))
        .accessibilityIdentifier("home.composer.worktree")
    }
}

/// Resolves the Git worktree choices for Home's floating pills and environment
/// sheet from the selected workspace, known folders, and loaded worktrees.
struct AidenHomeWorktreeOptions: Equatable {
    let selectedId: String
    let primary: AidenGitWorktree?
    let existingWorktrees: [AidenGitWorktree]
    let canCreateNewWorktree: Bool
    let startsInNewWorktree: Bool
    let workspacePillTitle: String
    let pillTitle: String
    let isHighlighted: Bool

    static func isGitWorkspace(_ workspace: AidenWorkspace, offersNewWorktree: Bool) -> Bool {
        if workspace.git?.isRepo == false { return false }
        return workspace.git?.isRepo == true
            || workspace.isManagedWorktree
            || workspace.branchName != nil
            || workspace.git?.branch != nil
            || offersNewWorktree
    }

    static func resolve(
        selected: AidenWorkspace,
        folders: [AidenWorkspace],
        remoteWorktrees: [AidenGitWorktree]?,
        offersNewWorktree: (String) -> Bool,
        startsInNewWorktree: Bool
    ) -> Self? {
        let selectedOffersNew = offersNewWorktree(selected.id)
        guard isGitWorkspace(selected, offersNewWorktree: selectedOffersNew) else { return nil }

        let folderIDs = Set(folders.map(\.id))
        let registeredRemote = remoteWorktrees?.filter { folderIDs.isEmpty || folderIDs.contains($0.id) }

        let primary: AidenGitWorktree? = {
            if let remotePrimary = registeredRemote?.first(where: { !$0.managed }) {
                return remotePrimary
            }
            if !selected.isManagedWorktree {
                return AidenGitWorktree(
                    id: selected.id,
                    name: selected.name,
                    branch: selected.branchName ?? selected.git?.branch ?? "",
                    managed: false
                )
            }
            if let repo = selected.repositoryName,
                let sibling = folders.first(where: {
                    !$0.isManagedWorktree && ($0.repositoryName == repo || $0.name == repo)
                })
            {
                return AidenGitWorktree(
                    id: sibling.id,
                    name: sibling.name,
                    branch: sibling.branchName ?? sibling.git?.branch ?? "",
                    managed: false
                )
            }
            return nil
        }()

        let existingWorktrees: [AidenGitWorktree] = {
            if let registeredRemote {
                return registeredRemote.filter { $0.id != primary?.id }
            }
            let repoKey = selected.repositoryName ?? (!selected.isManagedWorktree ? selected.name : nil)
            var result = folders.compactMap { folder -> AidenGitWorktree? in
                guard folder.isManagedWorktree else { return nil }
                if folder.id == selected.id {
                    return AidenGitWorktree(
                        id: folder.id,
                        name: folder.name,
                        branch: folder.branchName ?? folder.git?.branch ?? "",
                        managed: true
                    )
                }
                guard let repoKey,
                    folder.repositoryName == repoKey
                else { return nil }
                return AidenGitWorktree(
                    id: folder.id,
                    name: folder.name,
                    branch: folder.branchName ?? folder.git?.branch ?? "",
                    managed: true
                )
            }
            if selected.isManagedWorktree && !result.contains(where: { $0.id == selected.id }) {
                result.insert(
                    AidenGitWorktree(
                        id: selected.id,
                        name: selected.name,
                        branch: selected.branchName ?? selected.git?.branch ?? "",
                        managed: true
                    ),
                    at: 0
                )
            }
            return result
        }()

        let newWorktreeBaseId = primary?.id ?? selected.id
        let canCreateNewWorktree = offersNewWorktree(newWorktreeBaseId)
        let activeNewWorktree = startsInNewWorktree && canCreateNewWorktree

        let workspacePillTitle: String = {
            if selected.isManagedWorktree {
                return primary?.name ?? selected.repositoryName ?? selected.name
            }
            return selected.name
        }()

        let pillTitle: String = {
            if activeNewWorktree {
                return AidenNewWorktreeCopy.toggle
            }
            if selected.isManagedWorktree {
                return selected.branchName ?? selected.git?.branch ?? selected.name
            }
            if let branch = selected.branchName ?? selected.git?.branch, !branch.isEmpty {
                return branch
            }
            if let primaryBranch = primary?.branch, !primaryBranch.isEmpty {
                return primaryBranch
            }
            return String(localized: "Main")
        }()

        return Self(
            selectedId: selected.id,
            primary: primary,
            existingWorktrees: existingWorktrees,
            canCreateNewWorktree: canCreateNewWorktree,
            startsInNewWorktree: activeNewWorktree,
            workspacePillTitle: workspacePillTitle,
            pillTitle: pillTitle,
            isHighlighted: activeNewWorktree || selected.isManagedWorktree
        )
    }

    /// Case-insensitive workspace filter for the Home environment sheet.
    static func matchingFolders(_ folders: [AidenWorkspace], query: String) -> [AidenWorkspace] {
        let trimmed = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return folders }
        return folders.filter { folder in
            folder.name.localizedCaseInsensitiveContains(trimmed)
                || (folder.repositoryName?.localizedCaseInsensitiveContains(trimmed) == true)
                || (folder.branchName?.localizedCaseInsensitiveContains(trimmed) == true)
                || (folder.git?.branch?.localizedCaseInsensitiveContains(trimmed) == true)
        }
    }

    static func matchesJustChat(query: String) -> Bool {
        let trimmed = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return true }
        return AidenHomeEnvironmentCopy.justChat.localizedCaseInsensitiveContains(trimmed)
            || AidenHomeEnvironmentCopy.justChatDetail.localizedCaseInsensitiveContains(trimmed)
    }
}

enum AidenHomeEnvironmentCopy {
    static let title = String(localized: "Where it runs")
    static let justChat = String(localized: "Just chat")
    static let justChatDetail = String(localized: "Work without a folder")
}

/// Floating Liquid Glass pill positioned above Home's composer when open.
struct AidenHomeChipLabel: View {
    let systemImage: String
    let title: String
    let isOn: Bool
    let showsDisclosure: Bool

    @Environment(\.aidenPalette) private var palette

    var body: some View {
        HStack(spacing: 6) {
            Image(systemName: systemImage)
                .foregroundStyle(isOn ? palette.accent : palette.secondary)
                .accessibilityHidden(true)
            Text(title)
                .lineLimit(1)
                .truncationMode(.middle)
            if showsDisclosure {
                Image(systemName: "chevron.down")
                    .font(.caption2.weight(.semibold))
                    .foregroundStyle(palette.secondary)
                    .accessibilityHidden(true)
            }
        }
        .font(.footnote.weight(.medium))
        .foregroundStyle(palette.foreground)
        .padding(.horizontal, AidenSpacing.m)
        .frame(minHeight: 34)
        .aidenChromeGlass(isInteractive: true, in: Capsule())
    }
}

/// Where Home's next chat runs: the computer, when there's more than one, a
/// searchable list of folders (or Just chat), and Git worktree choices.
struct AidenHomeEnvironmentSheet: View {
    let flow: AidenNewWorkChatFlow
    let model: AidenHomeComposerModel
    let picker: AidenNewWorkPicker
    @Binding var worktreesByWorkspace: [String: [AidenGitWorktree]]

    @Environment(\.dismiss) private var dismiss
    @Environment(\.aidenPalette) private var palette
    @State private var searchText = ""

    private var instanceId: String? { picker.target?.instanceId }

    var body: some View {
        @Bindable var model = model
        let folders = flow.homeFolders(on: instanceId)
        let filteredFolders = AidenHomeWorktreeOptions.matchingFolders(folders, query: searchText)
        let showsJustChat = AidenHomeWorktreeOptions.matchesJustChat(query: searchText)
        let chosen = model.sendFolder(on: instanceId, using: flow)
        let remoteWorktrees = instanceId.flatMap { inst in
            chosen.flatMap { worktreesByWorkspace["\(inst):\($0.id)"] }
        }
        let worktreeOptions = chosen.flatMap { selected in
            AidenHomeWorktreeOptions.resolve(
                selected: selected,
                folders: folders,
                remoteWorktrees: remoteWorktrees,
                offersNewWorktree: { flow.homeOffersNewWorktree(in: $0, on: instanceId) },
                startsInNewWorktree: model.startsInNewWorktree
            )
        }
        NavigationStack {
            List {
                if picker.showsPicker, searchText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    Section("Computer") {
                        ForEach(picker.machines) { machine in
                            machineRow(machine)
                        }
                    }
                }
                Section("Folder") {
                    if showsJustChat {
                        placeRow(
                            title: AidenHomeEnvironmentCopy.justChat,
                            detail: AidenHomeEnvironmentCopy.justChatDetail,
                            systemImage: "bubble.left",
                            isChosen: chosen == nil,
                            identifier: "home.environment.justChat"
                        ) { choose(nil) }
                    }
                    ForEach(filteredFolders) { folder in
                        placeRow(
                            title: folder.name,
                            detail: detail(for: folder),
                            systemImage: folder.isManagedWorktree
                                ? "arrow.triangle.branch" : folder.hasFolder ? "folder" : "tray",
                            isChosen: chosen?.id == folder.id,
                            identifier: "home.environment.folder.\(folder.id)"
                        ) { choose(folder.id) }
                    }
                }
                if let worktreeOptions,
                    searchText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
                    (worktreeOptions.primary != nil && !worktreeOptions.existingWorktrees.isEmpty)
                        || worktreeOptions.canCreateNewWorktree
                {
                    Section {
                        if let primary = worktreeOptions.primary, !worktreeOptions.existingWorktrees.isEmpty {
                            placeRow(
                                title: primary.name,
                                detail: primary.branch.isEmpty ? String(localized: "Main checkout") : primary.branch,
                                systemImage: "folder",
                                isChosen: !worktreeOptions.startsInNewWorktree && chosen?.id == primary.id,
                                identifier: "home.environment.worktree.main"
                            ) { choose(primary.id) }
                            ForEach(worktreeOptions.existingWorktrees) { worktree in
                                placeRow(
                                    title: worktree.name,
                                    detail: worktree.branch.isEmpty ? nil : worktree.branch,
                                    systemImage: "arrow.triangle.branch",
                                    isChosen: !worktreeOptions.startsInNewWorktree && chosen?.id == worktree.id,
                                    identifier: "home.environment.worktree.\(worktree.id)"
                                ) { choose(worktree.id) }
                            }
                        }
                        if worktreeOptions.canCreateNewWorktree {
                            Toggle(
                                AidenNewWorktreeCopy.toggle,
                                isOn: Binding(
                                    get: { model.startsInNewWorktree },
                                    set: { isOn in
                                        if isOn, let primaryId = worktreeOptions.primary?.id, let instanceId {
                                            model.choose(folder: primaryId, on: instanceId)
                                        }
                                        model.startsInNewWorktree = isOn
                                    }
                                )
                            )
                            .tint(palette.accent)
                            .accessibilityIdentifier("home.environment.worktree")
                        }
                    } header: {
                        Text(String(localized: "Worktree"))
                    } footer: {
                        if worktreeOptions.canCreateNewWorktree {
                            Text(AidenNewWorktreeCopy.hint)
                        }
                    }
                }
            }
            .searchable(
                text: $searchText,
                placement: .navigationBarDrawer(displayMode: .always),
                prompt: Text(String(localized: "Search workspaces"))
            )
            .navigationTitle(AidenHomeEnvironmentCopy.title)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                        .accessibilityIdentifier("home.environment.done")
                }
            }
            .task(id: instanceId) {
                if let instanceId { await flow.refreshHomeFolders(on: instanceId) }
            }
            .task(id: chosen?.id) {
                guard let instanceId, let chosen else { return }
                let cacheKey = "\(instanceId):\(chosen.id)"
                guard worktreesByWorkspace[cacheKey] == nil,
                    AidenHomeWorktreeOptions.isGitWorkspace(
                        chosen,
                        offersNewWorktree: flow.homeOffersNewWorktree(in: chosen.id, on: instanceId)
                    ),
                    let list = await flow.homeGitWorktrees(for: chosen.id, on: instanceId),
                    !Task.isCancelled
                else { return }
                worktreesByWorkspace[cacheKey] = list
                for item in list {
                    worktreesByWorkspace["\(instanceId):\(item.id)"] = list
                }
            }
        }
        .presentationDetents([.medium, .large])
        .presentationDragIndicator(.visible)
    }

    private func choose(_ workspaceId: String?) {
        guard let instanceId else { return }
        model.choose(folder: workspaceId, on: instanceId)
    }

    private func detail(for folder: AidenWorkspace) -> String? {
        switch (folder.repositoryName, folder.branchName) {
        case (let repository?, let branch?) where repository != folder.name: "\(repository) · \(branch)"
        case (_, let branch?): branch
        case (let repository?, nil) where repository != folder.name: repository
        default: nil
        }
    }

    private func machineRow(_ machine: AidenNewWorkMachine) -> some View {
        let isPicked = picker.target?.instanceId == machine.id
        return Button {
            picker.pick(machine.id)
        } label: {
            HStack(spacing: AidenSpacing.m) {
                AidenMachineChip(label: machine.label)
                    .accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 2) {
                    Text(machine.label.name)
                        .foregroundStyle(palette.foreground)
                    if let detail = machine.detail {
                        Text(detail)
                            .font(.caption)
                            .foregroundStyle(palette.secondary)
                    }
                }
                Spacer(minLength: AidenSpacing.s)
                if isPicked {
                    Image(systemName: "checkmark")
                        .font(.body.weight(.semibold))
                        .foregroundStyle(palette.accent)
                        .accessibilityHidden(true)
                }
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(!machine.canBePicked)
        .opacity(machine.canBePicked ? 1 : 0.5)
        .accessibilityAddTraits(isPicked ? .isSelected : [])
        .accessibilityIdentifier("home.environment.machine.\(machine.id)")
    }

    private func placeRow(
        title: String,
        detail: String?,
        systemImage: String,
        isChosen: Bool,
        identifier: String,
        action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            HStack(spacing: AidenSpacing.m) {
                Image(systemName: systemImage)
                    .foregroundStyle(palette.secondary)
                    .frame(width: 24)
                    .accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 2) {
                    Text(title)
                        .foregroundStyle(palette.foreground)
                        .lineLimit(1)
                    if let detail {
                        Text(detail)
                            .font(.caption)
                            .foregroundStyle(palette.secondary)
                            .lineLimit(1)
                    }
                }
                Spacer(minLength: AidenSpacing.s)
                if isChosen {
                    Image(systemName: "checkmark")
                        .font(.body.weight(.semibold))
                        .foregroundStyle(palette.accent)
                        .accessibilityHidden(true)
                }
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(isChosen ? .isSelected : [])
        .accessibilityIdentifier(identifier)
    }
}
