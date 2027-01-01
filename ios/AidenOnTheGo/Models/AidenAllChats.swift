import Foundation

/// Every chat under the day it last moved, newest first.
struct AidenAllChats: Equatable, Sendable {
    struct Row: Identifiable, Equatable, Sendable {
        let id: AidenHostObjectID
        let row: AidenHomeRow
    }

    struct Day: Identifiable, Equatable, Sendable {
        /// The day's first moment, on this phone.
        let id: Date
        let title: String
        var rows: [Row]
    }

    private(set) var days: [Day] = []

    /// `computers` names each chat's computer, and is empty when there's only
    /// one to come from.
    static func make(
        entries: [AidenChatListEntry],
        computers: [String: String] = [:],
        now: Date,
        calendar: Calendar = .current
    ) -> Self {
        let allAway = !entries.contains(where: \.isOnline)
        var chats = Self()
        for entry in entries {
            // A computer's clock can run ahead: nothing is listed under tomorrow.
            let day = calendar.startOfDay(for: min(entry.updatedAt, now))
            let row = Row(
                id: entry.id, row: row(for: entry, computer: computers[entry.id.instanceId], allAway: allAway, now: now)
            )
            if chats.days.last?.id == day {
                chats.days[chats.days.count - 1].rows.append(row)
            } else {
                chats.days.append(Day(id: day, title: title(of: day, now: now, calendar: calendar), rows: [row]))
            }
        }
        return chats
    }

    private static func row(for entry: AidenChatListEntry, computer: String?, allAway: Bool, now: Date) -> AidenHomeRow {
        let isAway = !entry.isOnline && !allAway
        let detail = [entry.workspaceName, computer, isAway ? String(localized: "Offline") : nil].compactMap { $0 }
        return AidenHomeRow(
            route: entry.route, title: entry.title, status: entry.status(now: now),
            detail: detail.isEmpty ? nil : detail.joined(separator: " · "),
            time: .since(entry.updatedAt), isUnread: entry.chat.unread, marks: entry.marks, isDimmed: isAway
        )
    }

    private static func title(of day: Date, now: Date, calendar: Calendar) -> String {
        switch calendar.dateComponents([.day], from: day, to: calendar.startOfDay(for: now)).day ?? 0 {
        case ..<1: return String(localized: "Today")
        case 1: return String(localized: "Yesterday")
        default:
            let isThisYear = calendar.isDate(day, equalTo: now, toGranularity: .year)
            let style = AidenRowTime.style(calendar).day().month(.wide)
            return day.formatted(isThisYear ? style.weekday(.wide) : style.year())
        }
    }
}
