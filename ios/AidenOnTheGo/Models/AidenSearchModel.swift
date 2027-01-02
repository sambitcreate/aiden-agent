import Foundation
import Observation

/// A Bot conversation that matched a search, on the machine that holds it.
struct AidenSearchBotHit: Identifiable, Equatable, Sendable {
    /// The conversation. Host-scoped, because two machines can hold the same id.
    let id: AidenHostObjectID
    /// The Bot it belongs to, on that same machine.
    let botID: AidenHostObjectID
    let machineName: String
    let title: String
    let preview: String?
    let updatedAt: Date

    var route: AidenAppRoute { .bot(botID) }
}

/// A Bot that matched, once however it matched: its name, found on the
/// phone in the Bots the Inbox already holds, or what was said in its chat,
/// found by its own machine. Search shows it by name, as the Bots tab does.
struct AidenSearchBotResult: Identifiable, Equatable {
    /// The Bot, on its own machine.
    let id: AidenHostObjectID
    let name: String
    /// Nil when the Bot isn't in the machine's loaded list yet.
    let avatar: AidenBotAvatarView?
    let machineName: String
    let updatedAt: Date
    /// What its machine matched in the conversation, for VoiceOver to read.
    let preview: String?
    /// Its machine found the query in the Bot's conversation, not only its name.
    let matchedConversation: Bool

    var route: AidenAppRoute { .bot(id) }
}

/// What chat search reads: the same input the Inbox merges, from the Inbox store
/// (`init(store:)`).
struct AidenSearchChatInput {
    var snapshots: [AidenHostInboxSnapshot]
    var hiddenMachines: Set<String> = []
}

/// One paired machine as search sees it. Whether it can be asked, and how, is
/// the machine's own, never the selection's.
struct AidenSearchMachine {
    let instanceId: String
    let deviceId: String
    let name: String
    /// The machine negotiated `bot:read`. Without it there is nothing to find.
    let canReadBots: Bool
    /// Connected now. A machine that isn't is skipped, not connected for the search.
    let isConnected: Bool
    /// The Inbox treats it as gone: revoked, waiting to be purged, or needing to
    /// be paired again. Its Bots are neither searched nor shown, and it isn't
    /// named as one that couldn't be searched.
    var isBlocked = false
    let searchBots: @MainActor @Sendable (_ query: String) async throws -> [AidenBotConversationItem]

    var canBeAsked: Bool { canReadBots && isConnected && !isBlocked }
}

@MainActor @Observable
final class AidenSearchModel {
    /// Waits for the last keystroke before a machine is asked.
    static let debounce = Duration.milliseconds(300)
    /// The most a Bot search query carries (`AidenBotConversationQuery`).
    static let maxBotQueryScalars = 200

    var query = ""
    /// Which kinds of result show (All, Chats or Bots). Chats asks no machine;
    /// a scope without Bots asks none either.
    var scope: AidenSearchScope = .all
    /// Whether the drawer's search page is up. The query outlives it, so the
    /// page opens again where the person left it.
    var isPresented = false
    private var isSearching = false
    /// The query the newest `run()` asked about. Bot state belongs to it; for
    /// any other query (a keystroke the view hasn't run yet) it is stale.
    private var runQuery: String?
    /// Whether `runQuery`'s Bot search has settled: every machine it asked has
    /// answered or failed, or there was nothing to ask. A run that is stopped
    /// part way leaves it unsettled, so the next frame reads as searching.
    private var botsSettled = true
    private var skippedMachines: Set<String> = []
    private var failedMachines: Set<String> = []
    private var hitsByMachine: [String: [AidenSearchBotHit]] = [:]
    /// The query `hitsByMachine` answers, kept while the same query is asked again.
    @ObservationIgnored private var shownQuery: String?

    @ObservationIgnored private let chatInput: @MainActor () -> AidenSearchChatInput
    @ObservationIgnored private let machines: @MainActor () -> [AidenSearchMachine]
    @ObservationIgnored private let now: () -> Date
    @ObservationIgnored private let clock: any Clock<Duration>
    /// Each `run()` takes a number. Only the newest one may change what's shown.
    @ObservationIgnored private var generation = 0
    @ObservationIgnored private var inFlight: Task<Void, Never>?
    /// The query whose search finished with every machine answering, the
    /// machines it asked, and when. The view runs a search each time it
    /// appears, and a fold builds a new one; the same query to the same
    /// machines soon after keeps what's shown. A machine that failed is asked
    /// again, and an answer older than `answerLifetime` is asked again, so a
    /// Bot's new conversations show.
    @ObservationIgnored private var answered: (query: String, machines: Set<String>, at: Date)?

    /// How long a finished search stands for the same query.
    static let answerLifetime: TimeInterval = 30

    init(
        chatInput: @escaping @MainActor () -> AidenSearchChatInput,
        machines: @escaping @MainActor () -> [AidenSearchMachine],
        now: @escaping () -> Date = Date.init,
        clock: any Clock<Duration> = ContinuousClock()
    ) {
        self.chatInput = chatInput
        self.machines = machines
        self.now = now
        self.clock = clock
    }

    /// What is searched for. The view runs a search for each change of it.
    var trimmedQuery: String {
        query.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    /// Bot conversations found so far, newest first. Read against the machines
    /// as they are now, so a machine that was revoked, hidden or forgotten after
    /// its hits landed has none left, without waiting for another keystroke.
    var bots: [AidenSearchBotHit] {
        // An older query's hits never show under the new one.
        guard searchesBots, isSearching, runQuery == trimmedQuery else { return [] }
        let current = machines()
        let shown = Set(current.filter { !$0.isBlocked }.map { Self.key($0.instanceId, $0.deviceId) })
        return Self.merged(
            hitsByMachine.filter { entry in
                entry.value.first.map { shown.contains(Self.key($0.id.instanceId, $0.id.deviceId)) } ?? false
            },
            order: current
        )
    }

    /// Every Bot that matched, newest first: those whose conversation a
    /// machine matched, with any loaded Bot whose name holds the query. A
    /// name match asks nothing, so it shows as soon as it's typed.
    var botResults: [AidenSearchBotResult] {
        let text = trimmedQuery
        guard searchesBots, !text.isEmpty else { return [] }
        let current = machines().filter { !$0.isBlocked }
        let names = Dictionary(
            current.map { (Self.key($0.instanceId, $0.deviceId), $0.name) }, uniquingKeysWith: { first, _ in first })
        let rank = Dictionary(current.enumerated().map { ($1.instanceId, $0) }, uniquingKeysWith: { first, _ in first })
        let input = chatInput()
        var loaded: [AidenHostObjectID: (bot: AidenBotSummary, machine: String)] = [:]
        for snapshot in input.snapshots where !snapshot.isBlocked && !input.hiddenMachines.contains(snapshot.instanceId)
        {
            guard let machine = names[Self.key(snapshot.instanceId, snapshot.deviceId)] else { continue }
            for bot in snapshot.bots {
                loaded[
                    AidenHostObjectID(instanceId: snapshot.instanceId, deviceId: snapshot.deviceId, objectId: bot.id)] =
                    (bot, machine)
            }
        }
        var found: [AidenHostObjectID: AidenSearchBotResult] = [:]
        for hit in bots where found[hit.botID] == nil {
            let known = loaded[hit.botID]
            found[hit.botID] = AidenSearchBotResult(
                id: hit.botID,
                name: known?.bot.name ?? hit.title,
                avatar: known?.bot.avatar,
                machineName: hit.machineName,
                updatedAt: hit.updatedAt,
                preview: hit.preview,
                matchedConversation: true
            )
        }
        for (id, entry) in loaded
        where found[id] == nil
            && entry.bot.name.range(of: text, options: [.caseInsensitive, .diacriticInsensitive]) != nil
        {
            found[id] = AidenSearchBotResult(
                id: id,
                name: entry.bot.name,
                avatar: entry.bot.avatar,
                machineName: entry.machine,
                updatedAt: entry.bot.updatedAt,
                preview: nil,
                matchedConversation: false
            )
        }
        return found.values.sorted { left, right in
            if left.updatedAt != right.updatedAt { return left.updatedAt > right.updatedAt }
            let leftRank = rank[left.id.instanceId] ?? .max
            let rightRank = rank[right.id.instanceId] ?? .max
            if leftRank != rightRank { return leftRank < rightRank }
            return left.id.objectId < right.id.objectId
        }
    }

    /// Machines that have Bots but couldn't be searched: not connected, or
    /// they didn't answer. In the order the machines are listed. A machine that
    /// is revoked, hidden or gone isn't one the person is waiting on.
    var unsearchedMachines: [String] {
        guard searchesBots, isSearching else { return [] }
        return machines()
            .filter {
                $0.canReadBots && !$0.isBlocked
                    && (skippedMachines.contains($0.instanceId) || failedMachines.contains($0.instanceId))
            }
            .map(\.name)
    }

    private static func key(_ instanceId: String, _ deviceId: String) -> String {
        "\(instanceId)\u{0}\(deviceId)"
    }

    /// False for an empty or blank query, which shows nothing and asks nothing.
    var hasQuery: Bool { !trimmedQuery.isEmpty }

    /// Whether Bot results for the current query are still coming, which shows
    /// the skeleton. A query that hasn't been asked yet (the first frame after
    /// a keystroke, or the drawer reopening), or whose search was stopped
    /// before it settled, reads as searching while a machine can be asked, so
    /// it never shows "No results" or another query's hits.
    var isSearchingBots: Bool {
        let text = trimmedQuery
        guard searchesBots, !text.isEmpty else { return false }
        if runQuery == text, botsSettled { return false }
        return machines().contains(where: \.canBeAsked)
    }

    /// Matching loaded chats, as the Inbox places them. Read from the Inbox's
    /// own input on every call, so it follows the query as it's typed and asks
    /// no machine anything.
    var chats: [AidenUnifiedInboxRow] {
        let text = trimmedQuery
        guard scope.includes(.chat), !text.isEmpty else { return [] }
        let input = chatInput()
        let inbox = AidenUnifiedInbox.make(
            snapshots: input.snapshots,
            filter: .all,
            hiddenMachines: input.hiddenMachines,
            openChat: nil,
            now: now(),
            searchText: text,
            showAllEarlier: true
        )
        // Running chats are in no list of the Inbox, but a search must find them.
        // Bots are found by their own search, not as chats.
        return (inbox.needsYou + inbox.running + inbox.updates + inbox.earlier).filter { !$0.isBot }
    }

    /// What a chat row says about where it lives. Built once for a render, not
    /// once per row.
    func chatDetails() -> AidenSearchChatDetails {
        AidenSearchChatDetails(
            machineNames: Dictionary(
                machines().map { ($0.instanceId, $0.name) }, uniquingKeysWith: { first, _ in first }),
            snapshots: chatInput().snapshots
        )
    }

    /// Searches for the current query. Chats don't need it. This asks each
    /// connected machine that can read Bots, once, after the debounce. A newer
    /// call, or a cancelled caller, stops the older one, and an older query's
    /// reply that arrives anyway is dropped.
    func run() async {
        generation &+= 1
        let mine = generation
        inFlight?.cancel()
        inFlight = nil
        // A scope without Bots asks nothing. What an earlier run found stays,
        // so going back to All shows it again without asking twice.
        guard searchesBots else { return }
        let text = trimmedQuery
        let all = machines()
        if !text.isEmpty, let answered, answered.query == text,
            answered.machines == Self.askable(in: all),
            now().timeIntervalSince(answered.at) < Self.answerLifetime
        {
            return
        }
        // The same query asked again (the drawer reopening after the answer
        // aged, or after a machine failed) keeps what it shows and swaps in
        // each machine's newer answer as it lands. It only counts as shown
        // once a machine has answered: a run stopped before any answer leaves
        // the next one on the skeleton, not "No results".
        let revalidating = !text.isEmpty && shownQuery == text
        let askableNow = Self.askable(in: all)
        answered = nil
        if revalidating {
            // A machine that can't be asked now has nothing current to show.
            hitsByMachine = hitsByMachine.filter { askableNow.contains($0.key) }
            failedMachines.formIntersection(askableNow)
        } else {
            hitsByMachine = [:]
            failedMachines = []
            shownQuery = nil
        }
        skippedMachines = []
        guard !text.isEmpty else {
            isSearching = false
            runQuery = nil
            botsSettled = true
            return
        }
        isSearching = true
        runQuery = text
        skippedMachines = Self.skipped(in: all)
        let canAsk = !askableNow.isEmpty
        // The skeleton stays while any machine being asked has neither
        // answered nor failed: one that hadn't, or that connected since, has
        // nothing to show yet, and an empty list would read as "No results".
        let heardFrom = Set(hitsByMachine.keys).union(failedMachines)
        botsSettled = !(canAsk && (!revalidating || !askableNow.isSubset(of: heardFrom)))
        guard canAsk else {
            // Nothing was asked, so nothing is shown yet: a machine that
            // connects before the query is asked again starts on the skeleton.
            answered = (text, [], now())
            return
        }

        let work = Task { await self.askMachines(about: text, generation: mine) }
        inFlight = work
        await withTaskCancellationHandler {
            await work.value
        } onCancel: {
            work.cancel()
        }
    }

    private func askMachines(about text: String, generation mine: Int) async {
        do {
            try await clock.sleep(for: Self.debounce)
        } catch {
            // Stopped before asking: unsettled, so it still reads as searching.
            return
        }
        guard mine == generation else { return }
        // The machines may have changed while the person typed.
        let all = machines()
        skippedMachines = Self.skipped(in: all)
        let askable = all.filter(\.canBeAsked)
        guard !askable.isEmpty else {
            botsSettled = true
            return
        }
        let botQuery = String(String.UnicodeScalarView(text.unicodeScalars.prefix(Self.maxBotQueryScalars)))

        typealias Outcome = (machine: AidenSearchMachine, result: Result<[AidenBotConversationItem], Error>)
        await withTaskGroup(of: Outcome.self) { group in
            for machine in askable {
                group.addTask { @MainActor in
                    do {
                        return (machine, .success(try await machine.searchBots(botQuery)))
                    } catch {
                        return (machine, .failure(error))
                    }
                }
            }
            // Each machine's hits show as they arrive, so a slow one holds up no other.
            for await outcome in group {
                guard mine == generation else { continue }
                switch outcome.result {
                case .success(let items):
                    hitsByMachine[outcome.machine.instanceId] = Self.hits(from: items, on: outcome.machine)
                    failedMachines.remove(outcome.machine.instanceId)
                case .failure(let error):
                    // Stopping a search isn't a machine failing.
                    guard !aidenIsCancellation(error) else { continue }
                    failedMachines.insert(outcome.machine.instanceId)
                }
                shownQuery = text
            }
        }
        // A search stopped part way may have missed a machine's reply: it
        // stays unsettled. A machine that failed should be asked again.
        guard mine == generation, !Task.isCancelled else { return }
        botsSettled = true
        if failedMachines.isEmpty {
            answered = (text, Set(askable.map(\.instanceId)), now())
        }
    }

    private var searchesBots: Bool { scope.includes(.bot) }

    private static func askable(in machines: [AidenSearchMachine]) -> Set<String> {
        Set(machines.filter(\.canBeAsked).map(\.instanceId))
    }

    /// Machines with Bots that weren't connected when the search began.
    private static func skipped(in machines: [AidenSearchMachine]) -> Set<String> {
        Set(machines.filter { $0.canReadBots && !$0.isConnected }.map(\.instanceId))
    }

    private static func hits(from items: [AidenBotConversationItem], on machine: AidenSearchMachine)
        -> [AidenSearchBotHit]
    {
        // A Bot has one durable chat, so a Bot is one hit.
        aidenCanonicalBotConversations(items).map { item in
            AidenSearchBotHit(
                id: AidenHostObjectID(
                    instanceId: machine.instanceId, deviceId: machine.deviceId, objectId: item.chatId),
                botID: AidenHostObjectID(
                    instanceId: machine.instanceId, deviceId: machine.deviceId, objectId: item.botId),
                machineName: machine.name,
                title: item.title.isEmpty ? String(localized: "Untitled conversation") : item.title,
                preview: item.preview?.isEmpty == false ? item.preview : nil,
                updatedAt: item.updatedAt
            )
        }
    }

    /// Newest first, then the machines' order, so the list never depends on
    /// which machine answered first.
    private static func merged(_ hits: [String: [AidenSearchBotHit]], order: [AidenSearchMachine])
        -> [AidenSearchBotHit]
    {
        let rank = Dictionary(order.enumerated().map { ($1.instanceId, $0) }, uniquingKeysWith: { first, _ in first })
        return hits.values.flatMap { $0 }.sorted { left, right in
            if left.updatedAt != right.updatedAt { return left.updatedAt > right.updatedAt }
            let leftRank = rank[left.id.instanceId] ?? .max
            let rightRank = rank[right.id.instanceId] ?? .max
            if leftRank != rightRank { return leftRank < rightRank }
            return left.id.objectId < right.id.objectId
        }
    }
}

// MARK: - From the coordinator

extension AidenSearchMachine {
    /// Every paired machine, each judged on its own connection. Asking starts
    /// no connection and leaves the selection where it was.
    ///
    /// A machine the person hid from the Inbox isn't listed: it isn't asked, its
    /// hits aren't shown, and it isn't named.
    @MainActor
    static func machines(
        in coordinator: AidenRemoteCoordinator,
        preferences: AidenMachinePreferencesStore? = nil
    ) -> [AidenSearchMachine] {
        let preferences = preferences ?? .shared
        return coordinator.hosts.ordered.filter { !preferences.isHidden($0.instanceId) }.map { connection in
            let instanceId = connection.instanceId
            let deviceId = connection.installation.deviceId
            return AidenSearchMachine(
                instanceId: instanceId,
                deviceId: deviceId,
                name: connection.installation.name,
                canReadBots: connection.installation.isBotsEligible,
                isConnected: !connection.isBlockedFromInbox && connection.connectionState == .connected,
                isBlocked: connection.isBlockedFromInbox,
                searchBots: { [weak coordinator] query in
                    guard let coordinator else { throw CancellationError() }
                    let context = try coordinator.ownerContext(for: instanceId)
                    guard context.deviceId == deviceId else { throw AidenRemoteClientError.installationChanged }
                    do {
                        let client = try coordinator.remoteClient(for: context)
                        // The text goes as a query item, never in the path.
                        let page = try await client.botConversations(
                            query: AidenBotConversationQuery(query: query, limit: AidenBotWire.maxConversationPage))
                        guard coordinator.isLive(context) else { throw AidenRemoteClientError.installationChanged }
                        return page.conversations
                    } catch {
                        _ = await coordinator.handleCredentialRevocation(error, context: context)
                        throw error
                    }
                }
            )
        }
    }
}

/// Where each chat row lives: its machine's name and its workspace's name.
struct AidenSearchChatDetails {
    let machineNames: [String: String]
    let snapshots: [AidenHostInboxSnapshot]

    func machineName(for row: AidenUnifiedInboxRow) -> String? {
        machineNames[row.id.instanceId]
    }

    func workspaceName(for row: AidenUnifiedInboxRow) -> String? {
        guard case .chat(let summary, _) = row.content else { return nil }
        return snapshots.first {
            $0.instanceId == row.id.instanceId && $0.deviceId == row.id.deviceId
        }?.workspaceNames[summary.workspaceId]
    }
}

extension AidenSearchChatInput {
    /// Every machine's loaded chats, as the Inbox holds them, with the machines
    /// the person hid. Read inside a view body, it follows the store.
    @MainActor
    init(store: AidenUnifiedInboxStore) {
        self.init(snapshots: Array(store.snapshots.values), hiddenMachines: store.hiddenMachines)
    }
}
