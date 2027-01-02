import Foundation

enum AidenHomeSection: Hashable, Sendable {
    case needsYou, running, recent
}

/// Who a Home list item is. A chat's or Bot's id doesn't say which section it's
/// in, so a row that changes section moves there instead of being swapped.
enum AidenHomeItemID: Hashable, Sendable {
    case heading(AidenHomeSection)
    case chat(AidenHostObjectID)
    case bot(AidenHostObjectID)
    case more(AidenHomeSection)
}

struct AidenHomeRow: Equatable, Sendable {
    enum Time: Equatable, Sendable {
        case since(Date)
        /// How long it has been running.
        case started(Date)

        var date: Date {
            switch self {
            case .since(let date), .started(let date): date
            }
        }
    }

    let route: AidenAppRoute
    let title: String
    var status: AidenRowStatus?
    var detail: String?
    var time: Time?
    var isUnread = false
    var marks: [AidenTextRowMark] = []
    /// Its computer is away while others aren't.
    var isDimmed = false
    /// A working Bot, whose face stands where a chat has its time.
    var workingBot: AidenBotSummary?
}

/// Home's list: what needs the person, what's running, and then everything
/// else, newest first. Built from the whole Inbox, never the one on screen,
/// which the person may have filtered or searched.
struct AidenHomeSections: Equatable, Sendable {
    enum Content: Equatable, Sendable {
        case heading
        case row(AidenHomeRow)
        /// How many more there are. Under Recent it leads to every chat.
        case more(Int)
    }

    struct Item: Identifiable, Equatable, Sendable {
        let id: AidenHomeItemID
        let content: Content
    }

    static let needsYouLimit = 3
    static let runningLimit = 2
    static let recentLimit = 12

    private(set) var items: [Item] = []

    /// With no `recentLimit` Recent is the whole list and leads nowhere, for a
    /// list that stands beside the chat. `computers` names each row's computer,
    /// and is empty when there's only one to come from.
    static func make(
        inbox: AidenUnifiedInbox,
        snapshots: [String: AidenHostInboxSnapshot],
        hiddenMachines: Set<String>,
        computers: [String: String] = [:],
        digest: AidenHomeDigest = .empty,
        answered: Set<AidenHostObjectID> = [],
        recentLimit: Int? = Self.recentLimit,
        now: Date
    ) -> Self {
        let waiting = inbox.needsYou.filter(\.isOnline)
        let needsYou = waiting.filter { !answered.contains($0.id) }
        // An answered chat carries on with its run, a moment before its computer says so.
        let running = waiting.filter { answered.contains($0.id) } + inbox.running
        let claimed = Set((needsYou + running).map(\.itemID))

        let shown = snapshots.values.filter { !$0.isBlocked && !hiddenMachines.contains($0.instanceId) }
        // With every computer away, Home says so once instead of on each row.
        let allAway = !shown.contains(where: \.isOnline)
        var recent = AidenChatsList.entries(snapshots: Array(shown), hiddenMachines: []).map { entry in
            let computer = computers[entry.id.instanceId]
            return (
                id: AidenHomeItemID.chat(entry.id), date: entry.updatedAt,
                row: row(for: entry, computer: computer, allAway: allAway, now: now)
            )
        }
        recent += digest.rows.compactMap { news in
            guard let snapshot = snapshots[news.instanceId], let row = row(
                for: news, computer: computers[news.instanceId], isOnline: snapshot.isOnline, allAway: allAway
            ) else { return nil }
            let id = AidenHostObjectID(instanceId: news.instanceId, deviceId: snapshot.deviceId, objectId: news.bot.id)
            return (.bot(id), news.date, row(.bot(id)))
        }
        recent = recent.filter { !claimed.contains($0.id) }
            .enumerated()
            .sorted { $0.element.date == $1.element.date ? $0.offset < $1.offset : $0.element.date > $1.element.date }
            .map(\.element)

        var sections = Self()
        sections.add(
            .needsYou,
            rows: needsYou.map { ($0.itemID, needsYouRow($0, computer: computers[$0.id.instanceId], digest: digest)) },
            limit: needsYouLimit
        )
        sections.add(
            .running, rows: running.map { ($0.itemID, runningRow($0, computer: computers[$0.id.instanceId])) },
            limit: runningLimit
        )
        sections.add(.recent, rows: recent.map { ($0.id, $0.row) }, limit: recentLimit)
        // Every chat is one tap away, even while each one is listed above.
        if recent.isEmpty, recentLimit != nil, !sections.items.isEmpty {
            sections.items.append(Item(id: .more(.recent), content: .more(0)))
        }
        return sections
    }

    private mutating func add(_ section: AidenHomeSection, rows: [(id: AidenHomeItemID, row: AidenHomeRow)], limit: Int?) {
        guard !rows.isEmpty else { return }
        let shown = rows.prefix(limit ?? rows.count)
        items.append(Item(id: .heading(section), content: .heading))
        items += shown.map { Item(id: $0.id, content: .row($0.row)) }
        let left = rows.count - shown.count
        if left > 0 || (section == .recent && limit != nil) {
            items.append(Item(id: .more(section), content: .more(left)))
        }
    }

    // MARK: Rows

    private static func detail(_ parts: String?...) -> String? {
        let parts = parts.compactMap { $0 }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }

    private static func needsYouRow(
        _ row: AidenUnifiedInboxRow, computer: String?, digest: AidenHomeDigest
    ) -> AidenHomeRow {
        switch row.content {
        case .chat(let chat, let placement):
            let status = switch placement.tier {
            case AidenInbox.Tier.approval: AidenRowStatus(String(localized: "Needs approval"), tone: .warning)
            case AidenInbox.Tier.input: AidenRowStatus(String(localized: "Has a question"), tone: .warning)
            default: AidenRowStatus(String(localized: "Failed"), tone: .danger)
            }
            return AidenHomeRow(
                route: row.route, title: chat.title, status: status, detail: detail(row.workspaceName, computer),
                time: .since(chat.inbox.attentionSince ?? chat.inbox.lastAssistantAt ?? chat.updatedAt),
                isUnread: chat.unread, marks: chat.forkedFrom == nil ? [] : [.fork]
            )
        case .bot(let bot):
            let reason = AidenBotAttention.reason(bot) ?? String(localized: "Needs you")
            let news = digest.rows.first { $0.instanceId == row.id.instanceId && $0.bot.id == bot.id }
            return AidenHomeRow(
                route: row.route, title: bot.name, status: AidenRowStatus(reason, tone: .warning),
                detail: detail(news.flatMap { $0.title == reason ? nil : $0.title }, computer),
                time: .since(news?.date ?? bot.updatedAt)
            )
        }
    }

    private static func runningRow(_ row: AidenUnifiedInboxRow, computer: String?) -> AidenHomeRow {
        switch row.content {
        case .chat(let chat, _):
            AidenHomeRow(
                route: row.route, title: chat.title, detail: computer,
                time: .started(chat.inbox.runStartedAt ?? chat.updatedAt),
                marks: chat.forkedFrom == nil ? [] : [.fork]
            )
        case .bot(let bot):
            AidenHomeRow(route: row.route, title: bot.name, detail: computer, workingBot: bot)
        }
    }

    private static func row(for entry: AidenChatListEntry, computer: String?, allAway: Bool, now: Date) -> AidenHomeRow {
        let status = entry.status(now: now)
        let isAway = !entry.isOnline && !allAway
        return AidenHomeRow(
            route: entry.route, title: entry.title, status: status,
            detail: detail(status == nil ? nil : entry.workspaceName, computer, isAway ? String(localized: "Offline") : nil),
            time: .since(entry.updatedAt), isUnread: entry.chat.unread, marks: entry.marks, isDimmed: isAway
        )
    }

    /// A Bot's newest run. What it's doing now, or needs, has its own section,
    /// unless its computer is away and nobody can tell.
    private static func row(
        for news: AidenHomeDigest.Row, computer: String?, isOnline: Bool, allAway: Bool
    ) -> ((AidenAppRoute) -> AidenHomeRow)? {
        let status: AidenRowStatus?
        switch news.status {
        case .failed: status = AidenRowStatus(String(localized: "Failed"), tone: .danger)
        case .update: status = nil
        case .needsYou: status = AidenRowStatus(String(localized: "Needed you"), tone: .neutral)
        case .working: return nil
        }
        let isAway = !isOnline && !allAway
        let words = detail(
            news.status == .needsYou ? nil : news.title, computer, isAway ? String(localized: "Offline") : nil
        )
        return { route in
            AidenHomeRow(
                route: route, title: news.bot.name, status: status,
                detail: words,
                time: .since(news.date), isDimmed: isAway
            )
        }
    }
}

private extension AidenUnifiedInboxRow {
    var itemID: AidenHomeItemID { isBot ? .bot(id) : .chat(id) }
}

extension AidenChatListEntry {
    var marks: [AidenTextRowMark] {
        (chat.forkedFrom == nil ? [] : [.fork]) + (chat.inbox.pinnedAt == nil ? [] : [.pinned])
    }

    /// What a list says about the chat under its title. Nil for one with
    /// nothing going on. Nobody can tell what a chat on a computer that's away
    /// is doing now, so that one says what it was.
    func status(now: Date) -> AidenRowStatus? {
        let snoozed = AidenInbox.triageHold(AidenInbox.Signals(summary: chat, isOpen: false), now: now).snoozed
        switch chat.displayRowState {
        case .needsApproval, .needsInput:
            if snoozed { return AidenRowStatus(String(localized: "Snoozed"), tone: .neutral) }
            let asksApproval = chat.displayRowState == .needsApproval
            guard isOnline else {
                return AidenRowStatus(
                    asksApproval ? String(localized: "Needed approval") : String(localized: "Had a question"), tone: .neutral
                )
            }
            return AidenRowStatus(
                asksApproval ? String(localized: "Needs approval") : String(localized: "Has a question"), tone: .warning
            )
        case .working:
            return isOnline
                ? AidenRowStatus(String(localized: "Working"), tone: .working)
                : AidenRowStatus(String(localized: "Last seen running"), tone: .neutral)
        case .idle:
            return chat.showsFailed ? AidenRowStatus(String(localized: "Failed"), tone: .danger) : nil
        }
    }
}
