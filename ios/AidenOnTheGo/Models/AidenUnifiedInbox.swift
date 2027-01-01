import Foundation

/// One machine's chats as the Inbox last saw them. The Inbox merges these
/// into a single list (`AidenUnifiedInbox`); nothing here reads the network.
struct AidenHostInboxSnapshot: Equatable, Sendable {
    let instanceId: String
    let deviceId: String
    var chats: [AidenChatSummary]
    /// Workspace names for this machine only. Workspace ids are per machine
    /// ("default" exists everywhere), so rows are matched against their own
    /// machine's names, never a merged map.
    var workspaceNames: [String: String]
    var isOnline: Bool
    var isBlocked: Bool
    var fetchedAt: Date?
    /// What this machine takes from a row's swipes (`AidenInbox.rowOffer`).
    var supportsReadState = false
    var supportsTriage = false
    /// The machine's Bots as `GET /bots` last listed them. Empty for a machine
    /// that hasn't granted this phone `bot:read`, which is never asked.
    var bots: [AidenBotSummary] = []
    /// It can be reached, and hasn't said yet which Bots it has.
    var isWaitingForBots = false
}

/// When a Bot is the Inbox's business (spec, decision 2). Bot triage doesn't
/// exist, so a Bot is listed only while it needs the person, and shown in the
/// accessory while it runs.
enum AidenBotAttention {
    /// Open "Needs you" cards, a wait the Mac reports (revision 68: an approval,
    /// a question or a hand-off), or a session that stopped and waits on the person.
    static func needsYou(_ bot: AidenBotSummary) -> Bool {
        (bot.issueCount ?? 0) > 0 || bot.needsYou || bot.sessionState == .interrupted || bot.sessionState == .needsModel
    }

    static func isRunning(_ bot: AidenBotSummary) -> Bool {
        bot.sessionState == .running
    }

    /// What a Bot's row says about it. Nil for a Bot that's none of the Inbox's business.
    static func reason(_ bot: AidenBotSummary) -> String? {
        if let issues = bot.issueCount, issues > 0 {
            return issues == 1 ? String(localized: "1 thing needs you") : String(localized: "\(issues) things need you")
        }
        // Before Working: a running turn that waits on the person is waiting, not working.
        if bot.needsYou { return String(localized: "Waiting for you") }
        switch bot.sessionState {
        case .interrupted: return String(localized: "Interrupted")
        case .needsModel: return String(localized: "Needs an AI model")
        case .running: return String(localized: "Working")
        default: return nil
        }
    }
}

/// Which machines the Inbox lists. `machine` carries an `instanceId`.
enum AidenMachineFilter: Hashable, Codable, Sendable {
    case all
    case machine(String)
}

enum AidenUnifiedInboxRowContent: Equatable {
    case chat(AidenChatSummary, AidenInboxPlacement)
    /// Opens the Bot, and offers nothing else: there's no Bot triage.
    case bot(AidenBotSummary)
}

struct AidenUnifiedInboxRow: Identifiable, Equatable {
    /// Host-scoped: two machines can hold the same chat id.
    let id: AidenHostObjectID
    let content: AidenUnifiedInboxRowContent
    /// False for a machine that is offline; its rows stay, dimmed.
    let isOnline: Bool
    let isPinned: Bool
    /// From the row's own machine, because workspace ids repeat across machines.
    let workspaceName: String?
    /// What this row's swipes offer, on its own machine.
    let offer: AidenInboxRowOffer

    var isBot: Bool {
        if case .bot = content { return true }
        return false
    }

    /// Where tapping the row goes: a chat, or the Bot itself.
    var route: AidenAppRoute {
        isBot ? .bot(id) : .chat(id)
    }
}

/// Every machine's chats merged into the Inbox sections (spec, "Inbox").
/// Each machine's rows are placed by `AidenInboxProjection` on the phone's
/// clock, then merged: tier, then `placement.sortAt`, then the host-scoped id
/// (instance, device, chat id, each compared as a plain string, as the old
/// single-machine projection compares chat ids), so the order is the same
/// whatever order the snapshots arrive in.
struct AidenUnifiedInbox: Equatable {
    var needsYou: [AidenUnifiedInboxRow] = []
    /// Pinned rows first, then replies, each newest first. A running chat on an
    /// offline machine is here too, because nothing can confirm it's still running.
    var updates: [AidenUnifiedInboxRow] = []
    var earlier: [AidenUnifiedInboxRow] = []
    /// Running chats on online machines, oldest run first. The accessory shows
    /// these; the lists do not.
    var running: [AidenUnifiedInboxRow] = []
    var earlierOverflow = 0
    /// Chats marked Done with nothing newer since, newest first, capped at
    /// `AidenInbox.earlierLimit`. Only the Inbox's Done segment or Put away page lists them.
    var done: [AidenUnifiedInboxRow] = []
    /// Chats snoozed until a future time on this phone's clock, soonest first,
    /// capped at `AidenInbox.earlierLimit`. A chat that is both Done and snoozed stays in Done.
    var snoozed: [AidenUnifiedInboxRow] = []
    /// Rows that need the person on online, visible machines. Ignores the
    /// machine filter and the search text.
    var needsYouCount = 0
    /// A listed machine takes Done, so the Done segment has something to list.
    var supportsTriage = false

    /// A machine that is blocked, or hidden from the Inbox, contributes
    /// nothing, whatever the filter says. A duplicate snapshot of one
    /// machine (same instance and device) counts once, the first wins. A chat
    /// id repeated within one snapshot is one row: the copy placed first, in
    /// section order (Needs you, Pinned, Updates, Earlier, Running), is kept
    /// and `needsYouCount` counts each such chat once.
    static func make(
        snapshots: [AidenHostInboxSnapshot],
        filter: AidenMachineFilter,
        hiddenMachines: Set<String>,
        openChat: AidenHostObjectID?,
        now: Date,
        searchText: String = "",
        showAllEarlier: Bool = false
    ) -> Self {
        let searching = !searchText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        var inbox = Self()
        var needsYou: [Entry] = []
        var pinned: [Entry] = []
        var updates: [Entry] = []
        var earlier: [Entry] = []
        var running: [Entry] = []
        var done: [Entry] = []
        var snoozed: [Entry] = []
        var seenHosts = Set<HostKey>()
        var seenRows = Set<AidenHostObjectID>()
        var seenDone = Set<AidenHostObjectID>()
        var seenSnoozed = Set<AidenHostObjectID>()

        for snapshot in snapshots {
            guard !snapshot.isBlocked, !hiddenMachines.contains(snapshot.instanceId) else { continue }
            guard seenHosts.insert(HostKey(instanceId: snapshot.instanceId, deviceId: snapshot.deviceId)).inserted else { continue }
            let listed: Bool
            switch filter {
            case .all: listed = true
            case .machine(let instanceId): listed = instanceId == snapshot.instanceId
            }
            guard listed || snapshot.isOnline else { continue }

            // The open chat belongs to one machine; another machine's chat
            // with the same id is not open.
            let openChatID = openChat.flatMap {
                $0.instanceId == snapshot.instanceId && $0.deviceId == snapshot.deviceId ? $0.objectId : nil
            }
            func project(searchText: String) -> AidenInboxProjection {
                AidenInboxProjection.make(
                    chats: snapshot.chats,
                    workspaceNames: snapshot.workspaceNames,
                    openChatID: openChatID,
                    now: now,
                    searchText: searchText,
                    showAllEarlier: true,
                    earlierLimit: .max
                )
            }
            let projection = project(searchText: searchText)
            let botsNeedingYou = Self.unique(snapshot.bots.filter(AidenBotAttention.needsYou))
            if snapshot.isOnline {
                // Distinct chats, to agree with the deduped rows.
                let counted = searching ? project(searchText: "") : projection
                inbox.needsYouCount += Set(counted.needsYou.map(\.id)).count
                inbox.needsYouCount += botsNeedingYou.count
            }
            guard listed else { continue }
            if snapshot.supportsTriage { inbox.supportsTriage = true }

            func entries(_ rows: [AidenInboxProjection.Row], isPinned: Bool = false) -> [Entry] {
                rows.compactMap { row in
                    entry(row.summary, placement: row.placement, isPinned: isPinned)
                }
            }
            func entry(
                _ summary: AidenChatSummary,
                placement: AidenInboxPlacement,
                isPinned: Bool = false,
                bucket: EntryBucket = .main
            ) -> Entry? {
                let id = AidenHostObjectID(instanceId: snapshot.instanceId, deviceId: snapshot.deviceId, objectId: summary.id)
                switch bucket {
                case .main:
                    guard seenRows.insert(id).inserted else { return nil }
                case .done:
                    guard seenDone.insert(id).inserted else { return nil }
                case .snoozed:
                    guard seenSnoozed.insert(id).inserted else { return nil }
                }
                return Entry(
                    row: AidenUnifiedInboxRow(
                        id: id,
                        content: .chat(summary, placement),
                        isOnline: snapshot.isOnline,
                        isPinned: isPinned,
                        workspaceName: snapshot.workspaceNames[summary.workspaceId],
                        offer: AidenInbox.rowOffer(
                            for: summary,
                            isOpen: summary.id == openChatID,
                            now: now,
                            supportsReadState: snapshot.supportsReadState,
                            supportsTriage: snapshot.supportsTriage
                        )
                    ),
                    tier: placement.tier,
                    sortAt: placement.sortAt
                )
            }
            needsYou += entries(projection.needsYou)
            pinned += entries(projection.pinned, isPinned: true)
            updates += entries(projection.updates)
            earlier += entries(projection.earlier)
            // Done and Snoozed are their own lists: a search also brings triaged
            // chats into Earlier for All, and that mustn't empty Put away.
            done += snapshot.chats.compactMap { summary in
                guard let doneAt = Self.doneAt(summary, now: now),
                      !searching || Self.matches(summary, workspaceName: snapshot.workspaceNames[summary.workspaceId], searchText) else { return nil }
                return entry(summary, placement: .hidden(doneAt), bucket: .done)
            }
            snoozed += snapshot.chats.compactMap { summary in
                guard let until = Self.snoozedUntil(summary, now: now),
                      !searching || Self.matches(summary, workspaceName: snapshot.workspaceNames[summary.workspaceId], searchText) else { return nil }
                return entry(summary, placement: .hidden(until), bucket: .snoozed)
            }
            if snapshot.isOnline {
                running += entries(projection.working)
            } else {
                pinned += entries(projection.working.filter { $0.summary.inbox.pinnedAt != nil }, isPinned: true)
                updates += entries(projection.working.filter { $0.summary.inbox.pinnedAt == nil })
            }

            // Bots after chats, so a chat keeps its row if a Bot shares its id.
            // No Bot has a placement, so each sorts by `updatedAt` among the rows
            // of its section. A Bot's run can't be seen on a machine that's gone,
            // so an offline machine's running Bots are left out.
            func botEntries(_ bots: [AidenBotSummary]) -> [Entry] {
                bots.compactMap { bot in
                    if searching, !bot.name.localizedCaseInsensitiveContains(searchText.trimmingCharacters(in: .whitespacesAndNewlines)) {
                        return nil
                    }
                    let id = AidenHostObjectID(instanceId: snapshot.instanceId, deviceId: snapshot.deviceId, objectId: bot.id)
                    guard seenRows.insert(id).inserted else { return nil }
                    return Entry(
                        row: AidenUnifiedInboxRow(
                            id: id,
                            content: .bot(bot),
                            isOnline: snapshot.isOnline,
                            isPinned: false,
                            workspaceName: nil,
                            offer: AidenInboxRowOffer(markRead: false, done: false, snooze: false, alsoMarkRead: false)
                        ),
                        tier: AidenInbox.Tier.input,
                        sortAt: bot.updatedAt
                    )
                }
            }
            needsYou += botEntries(botsNeedingYou)
            if snapshot.isOnline {
                running += botEntries(Self.unique(snapshot.bots.filter { AidenBotAttention.isRunning($0) && !AidenBotAttention.needsYou($0) }))
            }
        }

        needsYou.sort { left, right in
            if left.tier != right.tier { return left.tier < right.tier }
            return Self.oldestFirst(left, right)
        }
        pinned.sort(by: Self.newestFirst)
        updates.sort(by: Self.newestFirst)
        earlier.sort(by: Self.newestFirst)
        running.sort(by: Self.oldestFirst)
        done.sort(by: Self.newestFirst)
        snoozed.sort(by: Self.oldestFirst)

        inbox.needsYou = needsYou.map(\.row)
        inbox.updates = (pinned + updates).map(\.row)
        inbox.running = running.map(\.row)
        inbox.done = Array(done.prefix(AidenInbox.earlierLimit)).map(\.row)
        inbox.snoozed = Array(snoozed.prefix(AidenInbox.earlierLimit)).map(\.row)
        let earlierRows = earlier.map(\.row)
        if searching || showAllEarlier {
            inbox.earlier = earlierRows
        } else {
            let capped = AidenInboxProjection.capEarlier(earlierRows, limit: AidenInbox.earlierLimit) { $0.id == openChat }
            inbox.earlier = capped.rows
            inbox.earlierOverflow = capped.overflow
        }
        return inbox
    }

    /// When a chat was marked Done, while that holds: it is idle and nothing
    /// newer has arrived since. Nil for any other chat.
    static func doneAt(_ summary: AidenChatSummary, now: Date) -> Date? {
        guard summary.displayRowState == .idle, let doneAt = summary.inbox.doneAt,
              AidenInbox.triageHold(AidenInbox.Signals(summary: summary, isOpen: false), now: now).done else { return nil }
        return doneAt
    }

    /// When a snoozed chat wakes, while the snooze holds on this phone's clock
    /// and the chat is neither active nor held Done. A chat that is both Done
    /// and snoozed stays in Done only.
    static func snoozedUntil(_ summary: AidenChatSummary, now: Date) -> Date? {
        guard summary.displayRowState == .idle, let until = summary.inbox.snoozedUntil, until > now else { return nil }
        let hold = AidenInbox.triageHold(AidenInbox.Signals(summary: summary, isOpen: false), now: now)
        guard !hold.done, hold.snoozed else { return nil }
        return until
    }

    private enum EntryBucket {
        case main, done, snoozed
    }

    /// The same match the Inbox's search uses: the title or the workspace's name.
    private static func matches(_ summary: AidenChatSummary, workspaceName: String?, _ searchText: String) -> Bool {
        let query = searchText.trimmingCharacters(in: .whitespacesAndNewlines)
        return summary.title.localizedCaseInsensitiveContains(query)
            || (workspaceName?.localizedCaseInsensitiveContains(query) ?? false)
    }

    /// One Bot per id, the first listed.
    private static func unique(_ bots: [AidenBotSummary]) -> [AidenBotSummary] {
        var seen = Set<String>()
        return bots.filter { seen.insert($0.id).inserted }
    }

    private struct HostKey: Hashable {
        let instanceId: String
        let deviceId: String
    }

    /// A row with its sort inputs, read once.
    private struct Entry {
        let row: AidenUnifiedInboxRow
        let tier: Int
        let sortAt: Date
    }

    private static func newestFirst(_ left: Entry, _ right: Entry) -> Bool {
        left.sortAt == right.sortAt ? precedes(left.row.id, right.row.id) : left.sortAt > right.sortAt
    }

    private static func oldestFirst(_ left: Entry, _ right: Entry) -> Bool {
        left.sortAt == right.sortAt ? precedes(left.row.id, right.row.id) : left.sortAt < right.sortAt
    }

    /// Instance, then device, then chat id, as plain strings.
    private static func precedes(_ left: AidenHostObjectID, _ right: AidenHostObjectID) -> Bool {
        if left.instanceId != right.instanceId { return left.instanceId < right.instanceId }
        if left.deviceId != right.deviceId { return left.deviceId < right.deviceId }
        return left.objectId < right.objectId
    }
}

/// One machine's chat list as the Inbox sees it. `failure` is what a machine that
/// answered said. A machine that can't be reached has none.
struct AidenInboxMachineRead: Equatable {
    var presentation: AidenReadPresentation
    var failure: String?
}

/// What the Inbox shows. Everything but `rows` is why it has nothing to list, and
/// each of those ends: only a machine still being read shows `loading`.
enum AidenInboxListState: Equatable {
    case rows
    case loading
    /// Chats exist, and none of them is asking for anything.
    case caughtUp
    case noChats
    case offline(machines: Int)
    case failed(String)
    case allHidden

    /// A machine that may yet bring rows outranks one that can't, and an answer
    /// outranks a machine that gave none.
    static func make(hasRows: Bool, machines: [AidenInboxMachineRead], hasHiddenMachines: Bool) -> Self {
        if hasRows { return .rows }
        if machines.isEmpty { return hasHiddenMachines ? .allHidden : .noChats }
        let presentations = machines.map(\.presentation)
        if presentations.contains(.content) { return .caughtUp }
        if presentations.contains(.skeleton) { return .loading }
        if presentations.contains(.empty) { return .noChats }
        if let failure = machines.lazy.compactMap(\.failure).first { return .failed(failure) }
        return .offline(machines: machines.count)
    }
}

/// Whether there are older chats to read, on any machine the Inbox lists.
enum AidenInboxMoreChats: Equatable {
    case none
    case available
    case loading
    case failed(String)
}

// MARK: Tabs that list every machine

/// One machine's rows in a tab that lists every machine, such as Bots or
/// Workspaces. Ids from different machines can match ("default" is everywhere),
/// so a row is known by its `AidenHostObjectID`, never its bare id.
struct AidenMachineSection<Row: Identifiable>: Identifiable {
    let instanceId: String
    let rows: [Row]

    var id: String { instanceId }

    /// Under All, a section for each machine that has rows, in `machines`' order.
    /// Under one machine, only that machine's section, even when it's empty, so the
    /// tab can say there's nothing there.
    static func grouped(_ machines: [(instanceId: String, rows: [Row])], filter: AidenMachineFilter) -> [Self] {
        switch filter {
        case .all:
            machines.filter { !$0.rows.isEmpty }.map { Self(instanceId: $0.instanceId, rows: $0.rows) }
        case .machine(let instanceId):
            machines.filter { $0.instanceId == instanceId }.map { Self(instanceId: $0.instanceId, rows: $0.rows) }
        }
    }

    /// The sections a search leaves, grouped as `grouped` does: under All a machine
    /// with no match drops out whole, so its status line and switch never show
    /// without its name above them.
    static func searched(_ sections: [Self], filter: AidenMachineFilter, matching: (Row) -> Bool) -> [Self] {
        grouped(sections.map { (instanceId: $0.instanceId, rows: $0.rows.filter(matching)) }, filter: filter)
    }
}

/// A workspace as the Workspaces tab lists it, on its own machine.
struct AidenMachineWorkspaceRow: Identifiable, Equatable {
    let id: AidenHostObjectID
    let workspace: AidenWorkspace

    /// What one machine lists: its workspaces with a page of their own, less
    /// those archived on this device, by name. `archived` lists only those.
    static func rows(
        instanceId: String,
        deviceId: String,
        workspaces: [AidenWorkspace],
        archived: Bool = false,
        isArchived: (String) -> Bool
    ) -> [Self] {
        AidenNoWorkspace.choices(workspaces)
            .filter { isArchived($0.id) == archived }
            .sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
            .map { Self(id: AidenHostObjectID(instanceId: instanceId, deviceId: deviceId, objectId: $0.id), workspace: $0) }
    }
}

/// A Bot as the Bots tab lists it, on its own machine.
struct AidenMachineBotRow: Identifiable, Equatable {
    let id: AidenHostObjectID
    let bot: AidenBotSummary

    /// One machine's Bots as its snapshot holds them, newest first.
    static func rows(of snapshot: AidenHostInboxSnapshot) -> [Self] {
        snapshot.bots
            .sorted { $0.updatedAt > $1.updatedAt }
            .map { Self(id: AidenHostObjectID(instanceId: snapshot.instanceId, deviceId: snapshot.deviceId, objectId: $0.id), bot: $0) }
    }
}
