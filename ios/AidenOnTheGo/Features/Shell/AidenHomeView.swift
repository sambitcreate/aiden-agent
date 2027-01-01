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
        // so a cold launch has the Bots' news from the start.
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
                && !hiddenMachines.contains(connection.instanceId) {
                let instanceId = connection.instanceId
                let deviceId = connection.installation.deviceId
                guard AidenBotHostFeature.isAdvertised(
                          AidenBotHostFeature.proactive,
                          by: coordinator.knownServerFeatures(of: instanceId)
                      ),
                      let context = try? coordinator.ownerContext(for: instanceId),
                      let client = try? coordinator.remoteClient(for: context) else {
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

/// How Home's feed reads went, kept by the shell so they outlast a rebuilt
/// Home. A machine with no outcome yet is still being read.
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
            .flatMap { snapshot in snapshot.bots.map { AidenHomeDigest.BotEntry(instanceId: snapshot.instanceId, bot: $0) } }
    }

    static func route(_ entry: AidenHomeDigest.BotEntry, snapshots: [String: AidenHostInboxSnapshot]) -> AidenAppRoute? {
        guard let snapshot = snapshots[entry.instanceId] else { return nil }
        return .bot(AidenHostObjectID(instanceId: entry.instanceId, deviceId: snapshot.deviceId, objectId: entry.bot.id))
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

/// Where Home's rows and headings lead.
struct AidenHomeActions {
    let open: (AidenAppRoute) -> Void
    /// The Bots tab, where a Bot is made.
    let openBots: () -> Void
    let openWorkspaces: () -> Void
    /// Everything that needs the person, with Done and Snoozed beside it.
    let openInbox: () -> Void
    /// Nil beside an open chat, where the list already has every chat.
    let openAllChats: (() -> Void)?
    let showRunning: () -> Void
    let addComputer: () -> Void
}

/// Home, the Chats tab's list: a greeting, the Bots, what needs the person,
/// what's running, and the newest chats.
struct AidenHomeView: View {
    let coordinator: AidenRemoteCoordinator
    let store: AidenUnifiedInboxStore
    let feedModel: AidenHomeFeedModel
    /// The route the detail beside the list shows, so its row reads as chosen.
    /// Nil on a stack.
    var selection: AidenAppRoute? = nil
    /// Home's field and its ambient background are on screen. Beside an open
    /// chat the list is just a list.
    var showsField = true
    let actions: AidenHomeActions

    @AppStorage(AidenHomeVisit.defaultsKey) private var lastVisit: Double = 0
    /// The visit before this one, read once as Home appears, so "while you
    /// were away" holds while the person reads.
    @State private var previousVisit: Date?
    @State private var now = Date.now
    @Environment(\.aidenPalette) private var palette

    var body: some View {
        let hidden = store.hiddenMachines
        let bots = AidenHomeBots.entries(snapshots: store.snapshots, hiddenMachines: hidden)
        let shown = Set(bots.map(\.instanceId))
        let connected = shown.filter { coordinator.hosts.connection(for: $0)?.connectionState == .connected }
        AidenSteadyRows(page(bots: bots, connected: connected), hasRows: { !$0.sections.items.isEmpty }) { page in
            AidenHomeList(
                coordinator: coordinator,
                page: page,
                now: now,
                selection: selection,
                actions: actions,
                onOpen: open,
                onRetry: { Task { await retry() } },
                // A pull reads the Bots' news too, even news read a moment ago.
                onRefresh: refresh
            )
        }
        .aidenAmbientAurora(showsField)
        .background(palette.canvas.ignoresSafeArea())
        .navigationTitle("Chats")
        // Read again when a machine connects, not only on the next pass.
        .aidenTabTask(id: AidenHomeFeedKey(shown: shown, connected: connected)) {
            feedModel.keep(only: shown)
            guard !shown.isEmpty else { return }
            await feedModel.keepReading(coordinator: coordinator, hiddenMachines: hidden)
        }
        .aidenOnTabShown {
            if previousVisit == nil, lastVisit > 0 { previousVisit = Date(timeIntervalSince1970: lastVisit) }
            lastVisit = Date.now.timeIntervalSince1970
        }
        .aidenTabTask(id: 0) {
            // The rows' times, the greeting and ended snoozes follow this phone's clock.
            while !Task.isCancelled {
                now = .now
                store.refreshClock()
                try? await Task.sleep(for: .seconds(30))
            }
        }
    }

    private func page(bots: [AidenHomeDigest.BotEntry], connected: Set<String>) -> AidenHomePage {
        let hidden = store.hiddenMachines
        let reader = feedModel.reader
        let feed = Set(bots.map(\.instanceId)).sorted().flatMap { instanceId in
            reader.notifications(for: instanceId, grants: grants(on: instanceId))
                .map { AidenHomeDigest.FeedEntry(instanceId: instanceId, notification: $0) }
        }
        let digest = AidenHomeDigest.make(
            bots: bots, feed: feed, since: now.addingTimeInterval(-AidenHomeDigest.newsWindow)
        )
        let sections = AidenHomeSections.make(
            inbox: store.homeInbox,
            snapshots: store.snapshots,
            hiddenMachines: hidden,
            computers: store.roster.rowNames,
            digest: digest,
            answered: store.homeInbox.answeredRows(store.answeredPrompts),
            recentLimit: actions.openAllChats == nil ? nil : AidenHomeSections.recentLimit,
            now: now
        )
        let botsState = AidenHomeBotsState.make(
            hasBots: !bots.isEmpty,
            machines: AidenHomeBots.machines(coordinator: coordinator, snapshots: store.snapshots, hiddenMachines: hidden)
        )
        let hasComputers = !coordinator.installationStore.installations.isEmpty
        let status = AidenHomeStatusLine.resolve(
            machines: store.roster.statusMachines(),
            hasChats: !sections.items.isEmpty,
            listState: store.homeListState,
            chatsFailed: store.homeRefreshFailed,
            botNewsFailed: connected.contains { feedModel.outcomes[$0] == .failed && !reader.hasFullRead($0) },
            isExplained: coordinator.connectionIssue.map { !$0.isOutOfReach || actions.openAllChats == nil } ?? false
        )
        let isEmpty = hasComputers && sections.items.isEmpty
        let sprites = AidenHomeBotRoster.sprites(bots)
        return AidenHomePage(
            isAway: digest.hasNewSince(previousVisit),
            status: hasComputers ? status : nil,
            botsState: botsState,
            bots: sprites.compactMap { entry in
                AidenHomeBots.route(entry, snapshots: store.snapshots).map {
                    .init(
                        entry: entry,
                        words: AidenHomeBotRoster.words(for: entry, among: sprites, computers: store.roster.rowNames),
                        route: $0,
                        isOnline: store.snapshots[entry.instanceId]?.isOnline ?? false
                    )
                }
            },
            needsComputer: !hasComputers,
            isLoading: isEmpty && store.homeListState == .loading,
            setup: isEmpty && store.homeListState == .noChats && store.roster.offline.isEmpty ? setup(botsState) : nil,
            sections: sections
        )
    }

    private func setup(_ botsState: AidenHomeBotsState) -> AidenHomeSetup? {
        AidenHomeSetup.resolve(
            computers: store.roster.visible.map(\.name),
            makesBot: botsState == .noBots,
            addsWorkspace: coordinator.installationStore.activeInstallation?.hasNegotiatedAccess(to: .workspaceManage) == true,
            hasField: showsField
        )
    }

    private func grants(on instanceId: String) -> Set<AidenRemoteCapability> {
        AidenBotRoutineNotifier.audienceGrants(
            installation: coordinator.botInstallation(on: instanceId),
            server: coordinator.botServer(on: instanceId)
        )
    }

    private func open(_ route: AidenAppRoute) {
        if let id = route.chatID { store.homeModel(for: id.instanceId)?.markViewed(chatID: id.objectId) }
        actions.open(route)
    }

    private func refresh() async {
        async let lists: Void = store.refreshAll()
        async let feed: Void = feedModel.refresh(
            coordinator: coordinator, hiddenMachines: store.hiddenMachines, force: true
        )
        _ = await (lists, feed)
    }

    private func retry() async {
        for machine in store.roster.offline { store.reconnect(machine.id) }
        await refresh()
    }
}

/// Everything on Home that can move a row, drawn and held as one.
struct AidenHomePage: Equatable {
    struct Bot: Equatable, Identifiable {
        let entry: AidenHomeDigest.BotEntry
        let words: [String]
        let route: AidenAppRoute
        let isOnline: Bool

        var id: AidenAppRoute { route }
    }

    var isAway = false
    var status: AidenHomeStatusLine?
    var botsState = AidenHomeBotsState.none
    var bots: [Bot] = []
    var needsComputer = false
    var isLoading = false
    var setup: AidenHomeSetup?
    var sections = AidenHomeSections()
}

private struct AidenHomeList: View {
    let coordinator: AidenRemoteCoordinator
    let page: AidenHomePage
    let now: Date
    let selection: AidenAppRoute?
    let actions: AidenHomeActions
    let onOpen: (AidenAppRoute) -> Void
    let onRetry: () -> Void
    let onRefresh: () async -> Void

    @ScaledMetric(relativeTo: .subheadline) private var faceSize: CGFloat = 24
    @AppStorage(AidenHomeName.defaultsKey) private var localName = ""
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    var body: some View {
        List {
            greeting(isAway: page.isAway).homeRow()
            if let status = page.status { AidenComputerStatusLine(status: status, onRetry: onRetry).homeRow() }
            switch page.botsState {
            case .bots: botsRow(page.bots).homeRow()
            case .loading: botsSkeleton.homeRow()
            case .noBots, .offline, .none: EmptyView()
            }
            if page.needsComputer {
                AidenNoComputersEmptyView(surface: .chats, onAddComputer: actions.addComputer)
                    // A greedy row in a self-sizing list never settles.
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity)
                    .padding(.vertical, AidenSpacing.xxxl)
                    .homeRow()
            }
            if page.isLoading {
                AidenChatListSkeleton(rowCount: 6, accessibilityText: "Loading chats", inset: 0).homeRow()
            }
            if let setup = page.setup { setupRows(setup) }
            ForEach(page.sections.items) { item($0) }
        }
        .listStyle(.plain)
        .environment(\.defaultMinListRowHeight, AidenSettingsTokens.minimumHitSize)
        .aidenKeepsListScroll()
        .scrollContentBackground(.hidden)
        .refreshable { await onRefresh() }
    }

    // MARK: The top

    private func greeting(isAway: Bool) -> some View {
        VStack(alignment: .leading, spacing: AidenSpacing.xs) {
            Text(AidenGreeting.make(date: now, name: AidenHomeName.resolve(host: nil, local: localName)))
                .aidenType(.pageTitle)
                .foregroundStyle(palette.foreground)
                // With no title in the bar, this is the screen's heading for the rotor.
                .accessibilityAddTraits(.isHeader)
                .accessibilityIdentifier("home.greeting")
            if isAway {
                Text("Your Bots worked while you were away")
                    .aidenType(.control)
                    .foregroundStyle(palette.secondary)
                    .accessibilityIdentifier("home.greeting.away")
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.top, AidenSpacing.s)
        .padding(.bottom, AidenSpacing.m)
    }

    private func botsRow(_ bots: [AidenHomePage.Bot]) -> some View {
        let layout = dynamicTypeSize.isAccessibilitySize
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: 0))
            : AnyLayout(HStackLayout(spacing: AidenSpacing.xl))
        return layout {
            ForEach(bots) { bot in
                Button { onOpen(bot.route) } label: {
                    HStack(spacing: AidenSpacing.s) {
                        face(of: bot.entry.bot, on: bot.entry.instanceId)
                            .opacity(bot.isOnline ? 1 : 0.5)
                        Text(verbatim: bot.words.joined(separator: " · "))
                            .aidenType(.control)
                            .foregroundStyle(palette.secondary)
                            .lineLimit(dynamicTypeSize.isAccessibilitySize ? 2 : 1)
                            .multilineTextAlignment(.leading)
                    }
                    .frame(minHeight: AidenSettingsTokens.minimumHitSize)
                    .contentShape(Rectangle())
                }
                .buttonStyle(AidenPressStyle())
                .accessibilityLabel(bot.words.joined(separator: ", "))
                .accessibilityValue(
                    bot.isOnline ? AidenBotAttention.reason(bot.entry.bot) ?? "" : String(localized: "Offline")
                )
                .accessibilityHint("Opens the Bot.")
                .accessibilityIdentifier("home.bot")
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private var botsSkeleton: some View {
        HStack(spacing: AidenSpacing.xl) {
            ForEach(0..<3, id: \.self) { _ in
                AidenBotSkeletonBlock(width: 72, height: 24, radius: 12, reduceMotion: reduceMotion)
            }
        }
        .frame(maxWidth: .infinity, minHeight: AidenSettingsTokens.minimumHitSize, alignment: .leading)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Text("Loading your Bots"))
        .accessibilityIdentifier("home.bots.loading")
    }

    private func face(of bot: AidenBotSummary, on machine: String, isWorking: Bool = false) -> some View {
        AidenBotCanonicalAvatarView(
            coordinator: coordinator,
            machine: machine,
            botID: bot.id,
            avatar: bot.avatar,
            name: bot.name,
            size: min(faceSize, 44),
            working: isWorking,
            state: isWorking ? .thinking : nil
        )
    }

    // MARK: Nothing yet

    @ViewBuilder
    private func setupRows(_ setup: AidenHomeSetup) -> some View {
        Text(verbatim: setup.text)
            .aidenType(.rowValue)
            .foregroundStyle(palette.secondary)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.bottom, AidenSpacing.xl)
            .homeRow()
            .accessibilityIdentifier("home.setup")
        if setup.makesBot {
            setupRow("Make your first Bot", detail: "A helper you can chat with any time", action: actions.openBots) {
                Image(AidenChromeSymbols.bots)
            }
            .accessibilityIdentifier("home.bots.first")
        }
        if setup.addsWorkspace {
            setupRow("Add a workspace", detail: "A folder Aiden can work in", action: actions.openWorkspaces) {
                Image(AidenChromeSymbols.workspaces)
            }
            .accessibilityIdentifier("home.workspaces.first")
        }
    }

    private func setupRow(
        _ title: LocalizedStringResource, detail: LocalizedStringResource, action: @escaping () -> Void,
        icon: @escaping () -> Image
    ) -> some View {
        Button(action: action) {
            AidenTextRow(title: String(localized: title), detail: String(localized: detail)) {
                icon()
                    .aidenType(.rowTitle)
                    .foregroundStyle(palette.foreground)
                    .frame(minWidth: 24)
            } trailing: {
                rowChevron
            }
        }
        .buttonStyle(AidenTextRowButtonStyle())
        .aidenListRow()
    }

    /// At the accessibility sizes a row's trailing side goes under its words,
    /// where a chevron would be a line of its own.
    @ViewBuilder
    private var rowChevron: some View {
        if !dynamicTypeSize.isAccessibilitySize {
            AidenDisclosureMark().foregroundStyle(palette.secondary)
        }
    }

    // MARK: Sections

    @ViewBuilder
    private func item(_ item: AidenHomeSections.Item) -> some View {
        switch item.content {
        case .heading:
            if case .heading(let section) = item.id { heading(section) }
        case .row(let row):
            let isSelected = selection?.screen == row.route.screen
            Button { onOpen(row.route) } label: {
                AidenTextRow(row, now: now) {
                    if let bot = row.workingBot {
                        face(of: bot, on: row.route.instanceId ?? "", isWorking: true)
                    }
                }
                .aidenListScrollRow(item.id)
            }
            .buttonStyle(AidenTextRowButtonStyle())
            .accessibilityAddTraits(isSelected ? .isSelected : [])
            .aidenListRow(isSelected: isSelected)
        case .more(let count):
            if case .more(let section) = item.id { more(count, in: section) }
        }
    }

    @ViewBuilder
    private func heading(_ section: AidenHomeSection) -> some View {
        switch section {
        case .needsYou:
            AidenListSectionHeader(title: String(localized: "Needs you"), action: actions.openInbox)
                .padding(.top, AidenSpacing.s)
                .accessibilityHint("Opens the Inbox.")
                .accessibilityIdentifier("home.needsYou")
        case .running:
            AidenListSectionHeader(title: String(localized: "Running"))
                .padding(.top, AidenSpacing.s)
                .accessibilityIdentifier("home.running")
        case .recent:
            AidenListSectionHeader(title: String(localized: "Recent"), action: actions.openAllChats)
                .padding(.top, AidenSpacing.s)
                .accessibilityIdentifier("home.recent")
        }
    }

    private func more(_ count: Int, in section: AidenHomeSection) -> some View {
        let (title, spoken, action): (String, String, () -> Void) = switch section {
        case .needsYou:
            (String(localized: "\(count) more"), String(localized: "\(count) more need you"), actions.openInbox)
        case .running:
            (String(localized: "\(count) more"), String(localized: "\(count) more running"), actions.showRunning)
        case .recent:
            (String(localized: "All chats"), String(localized: "All chats"), actions.openAllChats ?? {})
        }
        return Button(action: action) {
            AidenTextRow(title: title, trailing: { rowChevron })
        }
        .buttonStyle(AidenTextRowButtonStyle())
        .accessibilityLabel(spoken)
        .accessibilityInputLabels([Text(verbatim: title)])
        .accessibilityIdentifier("home.\(section).more")
        .aidenListRow()
    }
}

/// The one line about its computers on a list of chats, and its button.
struct AidenComputerStatusLine: View {
    let status: AidenHomeStatusLine
    let onRetry: () -> Void

    @Environment(\.aidenPalette) private var palette
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    var body: some View {
        let layout = dynamicTypeSize.isAccessibilitySize
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: 0))
            : AnyLayout(HStackLayout(spacing: AidenSpacing.m))
        layout {
            Text(verbatim: status.text)
                .foregroundStyle(palette.secondary)
                .frame(maxWidth: .infinity, alignment: .leading)
                .aidenValueTransition()
                .accessibilityIdentifier("home.status")
            switch status.action {
            case .tryAgain:
                Button("Try again", action: onRetry)
                    .fontWeight(.semibold)
                    .foregroundStyle(palette.foreground)
                    .frame(minHeight: AidenSettingsTokens.minimumHitSize)
                    .contentShape(Rectangle())
                    .buttonStyle(AidenPressStyle(scale: 1))
                    .accessibilityIdentifier("home.status.retry")
            case .trying:
                Text("Trying…")
                    .foregroundStyle(palette.secondary)
            case nil:
                EmptyView()
            }
        }
        .aidenType(.control)
        .frame(minHeight: AidenSettingsTokens.minimumHitSize)
    }
}

extension AidenTextRow where Leading == EmptyView {
    /// `time` is the words for the row's date, when the list doesn't use the usual ones.
    init(
        _ row: AidenHomeRow, now: Date, time: ((Date) -> (text: String, spoken: String))? = nil,
        @ViewBuilder trailing: @escaping () -> Trailing
    ) {
        let words = row.time.map { when -> (text: String, spoken: String) in
            let words = time?(when.date)
                ?? (text: AidenRowTime.text(for: when.date, now: now), spoken: AidenRowTime.spoken(for: when.date, now: now))
            guard case .started = when else { return words }
            return (words.text, String(localized: "Started \(words.spoken)"))
        }
        self.init(
            title: row.title, status: row.status, detail: row.detail, time: words?.text, spokenTime: words?.spoken,
            marks: row.marks, isUnread: row.isUnread, isDimmed: row.isDimmed, trailing: trailing
        )
    }
}

extension View {
    /// Words on the page margin, straight on Home's background.
    func homeRow() -> some View {
        listRowInsets(EdgeInsets(top: 0, leading: AidenSpacing.xl, bottom: 0, trailing: AidenSpacing.xl))
            .listRowSeparator(.hidden)
            .listRowBackground(Color.clear)
    }
}

/// When the person last opened Home, kept on this device only.
enum AidenHomeVisit {
    static let defaultsKey = "aiden.home.lastVisit"
}
