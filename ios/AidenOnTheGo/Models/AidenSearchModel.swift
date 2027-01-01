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

/// The Bot half of a search: one query, from the pause in typing through each
/// machine's reply.
struct AidenBotSearchMachine: Equatable, Sendable {
    typealias RunID = Int

    /// What one machine has said about a run's query. Hits from an earlier
    /// answer stay when the machine is asked again and fails.
    struct Reply: Equatable, Sendable {
        var hits: [AidenSearchBotHit]?
        var failed = false
    }

    /// The machines as they were when a run looked, by instance id.
    struct Reach: Equatable, Sendable {
        var askable: Set<String> = []
        /// Machines with Bots that weren't connected.
        var skipped: Set<String> = []
    }

    struct Run: Equatable, Sendable {
        let id: RunID
        let query: String
        var skipped: Set<String>
        var replies: [String: Reply]
        /// It began with a machine to ask that has nothing to show yet. The
        /// skeleton stays until it settles: an empty list would read as "No results".
        let owesResults: Bool
    }

    /// The machines that answered a settled run, and when.
    struct Answer: Equatable, Sendable {
        let machines: Set<String>
        let at: Date
    }

    enum State: Equatable, Sendable {
        case idle
        case debouncing(Run)
        case asking(Run, asked: Set<String>)
        /// Ended before every machine was heard from.
        case stopped(Run)
        /// Nothing left to wait for. No `answer` when a machine failed, or when
        /// none was left to ask after the debounce.
        case settled(Run, answer: Answer?)
    }

    enum Event: Equatable, Sendable {
        /// The view asks for the query as it is now, which may be blank or unchanged.
        case search(query: String, reach: Reach, at: Date)
        /// The scope no longer shows Bots. What was found stays for when it does.
        case leftBots
        case debounceElapsed(RunID, Reach)
        case answered(RunID, machine: String, [AidenSearchBotHit])
        case failed(RunID, machine: String)
        case everyMachineSettled(RunID, at: Date)
        case cancelled(RunID)
    }

    enum Effect: Equatable, Sendable {
        case cancelWork
        case startWork(RunID)
    }

    /// How long a finished search stands for the same query.
    static let answerLifetime: TimeInterval = 30

    private(set) var state: State = .idle
    private var lastRunID: RunID = 0

    var run: Run? {
        switch state {
        case .idle: nil
        case .debouncing(let run), .asking(let run, _), .stopped(let run), .settled(let run, _): run
        }
    }

    /// Whether what shows for `run` is all there is to wait for.
    var isSettled: Bool {
        switch state {
        case .idle, .settled: true
        case .debouncing(let run), .asking(let run, _), .stopped(let run): !run.owesResults
        }
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (event, state) {
        case (.search(let query, let reach, let time), _):
            return search(query, reach: reach, at: time)

        case (.leftBots, .debouncing(let run)), (.leftBots, .asking(let run, _)):
            return leaveWork(for: .stopped(run))
        case (.leftBots, .idle), (.leftBots, .stopped), (.leftBots, .settled):
            return []

        case (.debounceElapsed(let id, let reach), .debouncing(var run)) where run.id == id:
            run.skipped = reach.skipped
            state = reach.askable.isEmpty ? .settled(run, answer: nil) : .asking(run, asked: reach.askable)
            return []

        case (.answered(let id, let machine, let hits), .asking(var run, asked: let asked)) where run.id == id:
            run.replies[machine] = Reply(hits: hits)
            state = .asking(run, asked: asked)
            return []

        case (.failed(let id, let machine), .asking(var run, asked: let asked)) where run.id == id:
            run.replies[machine, default: Reply()].failed = true
            state = .asking(run, asked: asked)
            return []

        case (.everyMachineSettled(let id, let time), .asking(let run, asked: let asked)) where run.id == id:
            // A machine that failed should be asked again, so nothing stands.
            let anyFailed = run.replies.values.contains(where: \.failed)
            state = .settled(run, answer: anyFailed ? nil : Answer(machines: asked, at: time))
            return []

        case (.cancelled(let id), .debouncing(let run)) where run.id == id,
             (.cancelled(let id), .asking(let run, _)) where run.id == id:
            state = .stopped(run)
            return []

        case (.debounceElapsed(let id, _), _), (.answered(let id, _, _), _), (.failed(let id, _), _),
             (.everyMachineSettled(let id, _), _), (.cancelled(let id), _):
            // A stopped run's machines can still reply, so that is no surprise.
            if case .stopped = state { return [] }
            if run?.id == id { AidenMachineTrace.refused(event, in: state, by: Self.self) }
            return []
        }
    }

    private mutating func search(_ query: String, reach: Reach, at time: Date) -> [Effect] {
        guard !query.isEmpty else { return leaveWork(for: .idle) }
        if case .settled(let run, let answer?) = state, run.query == query,
           answer.machines == reach.askable,
           time.timeIntervalSince(answer.at) < Self.answerLifetime {
            return []
        }
        // The same query asked again (the drawer reopening after the answer
        // aged, or after a machine failed) keeps what it shows and swaps in
        // each machine's newer reply as it lands. A machine that can't be asked
        // now has nothing current to show.
        let kept = run.flatMap { $0.query == query ? $0.replies.filter { reach.askable.contains($0.key) } : nil } ?? [:]
        lastRunID += 1
        let next = Run(
            id: lastRunID,
            query: query,
            skipped: reach.skipped,
            replies: kept,
            owesResults: !reach.askable.isSubset(of: Set(kept.keys))
        )
        guard !reach.askable.isEmpty else {
            return leaveWork(for: .settled(next, answer: Answer(machines: [], at: time)))
        }
        return leaveWork(for: .debouncing(next)) + [.startWork(next.id)]
    }

    /// The one way out of a run whose work is still going.
    private mutating func leaveWork(for next: State) -> [Effect] {
        let wasWorking = switch state {
        case .debouncing, .asking: true
        case .idle, .stopped, .settled: false
        }
        state = next
        return wasWorking ? [.cancelWork] : []
    }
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
    /// What the view reads of the Bot search, written only when it changes.
    /// `query` is the one the newest `run()` asked about: for any other (a
    /// keystroke the view hasn't run yet) the rest is stale.
    private struct Shown: Equatable {
        var query: String?
        var isSettled = true
        var skipped: Set<String> = []
        var replies: [String: AidenBotSearchMachine.Reply] = [:]
    }

    private var shown = Shown()
    @ObservationIgnored private var botSearch = AidenBotSearchMachine()
    @ObservationIgnored private var work = AidenTaskSlot<AidenBotSearchMachine.RunID>()

    @ObservationIgnored private let chatInput: @MainActor () -> AidenSearchChatInput
    @ObservationIgnored private let machines: @MainActor () -> [AidenSearchMachine]
    @ObservationIgnored private let now: () -> Date
    @ObservationIgnored private let clock: any Clock<Duration>
    /// How long a finished search stands for the same query. The view runs a
    /// search each time it appears, and a fold builds a new one, so the same
    /// query to the same machines soon after keeps what's shown. Later it is
    /// asked again, so a Bot's new conversations show.
    static let answerLifetime = AidenBotSearchMachine.answerLifetime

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
        guard searchesBots, let query = shown.query, query == trimmedQuery else { return [] }
        let current = machines()
        let listed = Set(current.filter { !$0.isBlocked }.map { Self.key($0.instanceId, $0.deviceId) })
        return Self.merged(
            shown.replies.compactMapValues(\.hits).filter { entry in
                entry.value.first.map { listed.contains(Self.key($0.id.instanceId, $0.id.deviceId)) } ?? false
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
        let names = Dictionary(current.map { (Self.key($0.instanceId, $0.deviceId), $0.name) }, uniquingKeysWith: { first, _ in first })
        let rank = Dictionary(current.enumerated().map { ($1.instanceId, $0) }, uniquingKeysWith: { first, _ in first })
        let input = chatInput()
        var loaded: [AidenHostObjectID: (bot: AidenBotSummary, machine: String)] = [:]
        for snapshot in input.snapshots where !snapshot.isBlocked && !input.hiddenMachines.contains(snapshot.instanceId) {
            guard let machine = names[Self.key(snapshot.instanceId, snapshot.deviceId)] else { continue }
            for bot in snapshot.bots {
                loaded[AidenHostObjectID(instanceId: snapshot.instanceId, deviceId: snapshot.deviceId, objectId: bot.id)] = (bot, machine)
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
        for (id, entry) in loaded where found[id] == nil
            && entry.bot.name.range(of: text, options: [.caseInsensitive, .diacriticInsensitive]) != nil {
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
        guard searchesBots, shown.query != nil else { return [] }
        let missing = shown.skipped.union(shown.replies.filter(\.value.failed).keys)
        return machines()
            .filter { $0.canReadBots && !$0.isBlocked && missing.contains($0.instanceId) }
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
        if shown.query == text, shown.isSettled { return false }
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
            machineNames: Dictionary(machines().map { ($0.instanceId, $0.name) }, uniquingKeysWith: { first, _ in first }),
            snapshots: chatInput().snapshots
        )
    }

    /// Searches for the current query. Chats don't need it. This asks each
    /// connected machine that can read Bots, once, after the debounce. A newer
    /// call, or a cancelled caller, stops the older one, and an older query's
    /// reply that arrives anyway is dropped.
    func run() async {
        // A scope without Bots asks nothing. What an earlier run found stays,
        // so going back to All shows it again without asking twice.
        guard searchesBots else {
            send(.leftBots)
            return
        }
        send(.search(query: trimmedQuery, reach: Self.reach(of: machines()), at: now()))
        guard let task = work.task else { return }
        await withTaskCancellationHandler {
            await task.value
        } onCancel: {
            task.cancel()
        }
    }

    private func send(_ event: AidenBotSearchMachine.Event) {
        for effect in botSearch.handle(event) { perform(effect) }
        let next = Shown(
            query: botSearch.run?.query,
            isSettled: botSearch.isSettled,
            skipped: botSearch.run?.skipped ?? [],
            replies: botSearch.run?.replies ?? [:]
        )
        if shown != next { shown = next }
    }

    private func perform(_ effect: AidenBotSearchMachine.Effect) {
        switch effect {
        case .cancelWork:
            work.cancel()
        case .startWork(let id):
            work.start(id) {
                await self.askMachines(id)
                self.work.finish(id)
            }
        }
    }

    private func askMachines(_ id: AidenBotSearchMachine.RunID) async {
        do {
            try await clock.sleep(for: Self.debounce)
        } catch {
            send(.cancelled(id))
            return
        }
        // The machines may have changed while the person typed.
        let all = machines()
        send(.debounceElapsed(id, Self.reach(of: all)))
        guard case .asking(let run, _) = botSearch.state, run.id == id else { return }
        let botQuery = String(String.UnicodeScalarView(run.query.unicodeScalars.prefix(Self.maxBotQueryScalars)))

        typealias Outcome = (machine: AidenSearchMachine, result: Result<[AidenBotConversationItem], Error>)
        await withTaskGroup(of: Outcome.self) { group in
            for machine in all where machine.canBeAsked {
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
                switch outcome.result {
                case .success(let items):
                    send(.answered(id, machine: outcome.machine.instanceId, Self.hits(from: items, on: outcome.machine)))
                case .failure:
                    // Stopping a search isn't a machine failing. Asked of the
                    // search, not the error: a refused certificate also ends
                    // as a cancelled request.
                    guard !Task.isCancelled else { continue }
                    send(.failed(id, machine: outcome.machine.instanceId))
                }
            }
        }
        // A search stopped part way may have missed a machine's reply.
        send(Task.isCancelled ? .cancelled(id) : .everyMachineSettled(id, at: now()))
    }

    private var searchesBots: Bool { scope.includes(.bot) }

    private static func reach(of machines: [AidenSearchMachine]) -> AidenBotSearchMachine.Reach {
        AidenBotSearchMachine.Reach(
            askable: Set(machines.filter(\.canBeAsked).map(\.instanceId)),
            skipped: Set(machines.filter { $0.canReadBots && !$0.isConnected }.map(\.instanceId))
        )
    }

    private static func hits(from items: [AidenBotConversationItem], on machine: AidenSearchMachine) -> [AidenSearchBotHit] {
        // A Bot has one durable chat, so a Bot is one hit.
        aidenCanonicalBotConversations(items).map { item in
            AidenSearchBotHit(
                id: AidenHostObjectID(instanceId: machine.instanceId, deviceId: machine.deviceId, objectId: item.chatId),
                botID: AidenHostObjectID(instanceId: machine.instanceId, deviceId: machine.deviceId, objectId: item.botId),
                machineName: machine.name,
                title: item.title.isEmpty ? String(localized: "Untitled conversation") : item.title,
                preview: item.preview?.isEmpty == false ? item.preview : nil,
                updatedAt: item.updatedAt
            )
        }
    }

    /// Newest first, then the machines' order, so the list never depends on
    /// which machine answered first.
    private static func merged(_ hits: [String: [AidenSearchBotHit]], order: [AidenSearchMachine]) -> [AidenSearchBotHit] {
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
        preferences: AidenMachinePreferencesStore = .shared
    ) -> [AidenSearchMachine] {
        coordinator.hosts.ordered.filter { !preferences.isHidden($0.instanceId) }.map { connection in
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
                        let page = try await client.botConversations(query: AidenBotConversationQuery(query: query, limit: AidenBotWire.maxConversationPage))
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
