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
        let machines = AidenHomeBots.machines(coordinator: coordinator, snapshots: store.snapshots, hiddenMachines: hidden)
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
                let nameLayout = dynamicTypeSize.isAccessibilitySize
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
        case .working: AidenStatusChip("Working", tone: .working)
        case .failed: AidenStatusChip("Failed", tone: .danger)
        case .update: EmptyView()
        }
    }
}

