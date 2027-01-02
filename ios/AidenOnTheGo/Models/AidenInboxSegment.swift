import Foundation

/// The segments over the Inbox filter of the Chats tab
/// (docs/plans/ios-new-direction/t1a-shell.md §2): everything, only what
/// waits on the person, or what they marked Done.
enum AidenInboxSegment: String, CaseIterable, Identifiable, Hashable, Codable, Sendable {
    case all
    case needsYou
    case done
    case snoozed

    var id: String { rawValue }

    /// The segment's name. Needs you carries its count while it has one.
    func title(needsYouCount: Int) -> String {
        switch self {
        case .all: String(localized: "All")
        case .needsYou:
            needsYouCount > 0
                ? String(localized: "Needs you · \(needsYouCount)")
                : String(localized: "Needs you")
        case .done: String(localized: "Done")
        case .snoozed: String(localized: "Snoozed")
        }
    }
}

/// One titled run of rows in the Inbox list.
struct AidenInboxListSection: Identifiable, Equatable {
    enum Kind: String, Equatable {
        case needsYou
        case updates
        case earlier
        case done
        case snoozed
    }

    let kind: Kind
    let rows: [AidenUnifiedInboxRow]

    var id: String { kind.rawValue }

    /// The Inbox section this run is, for its usual heading. Done and Snoozed have none.
    var inboxSection: AidenInboxSection? {
        switch kind {
        case .needsYou: .needsYou
        case .updates: .updates
        case .earlier: .earlier
        case .done, .snoozed: nil
        }
    }

    var title: String {
        if let section = inboxSection { return section.title }
        return switch kind {
        case .snoozed: String(localized: "Snoozed")
        default: String(localized: "Done")
        }
    }
}

extension AidenUnifiedInbox {
    /// The sections a segment lists, leaving out any with no rows. All is the
    /// Inbox as it always was; the others are a slice of it.
    func sections(for segment: AidenInboxSegment) -> [AidenInboxListSection] {
        let sections: [AidenInboxListSection] = switch segment {
        case .all:
            [.init(kind: .needsYou, rows: needsYou), .init(kind: .updates, rows: updates), .init(kind: .earlier, rows: earlier)]
        case .needsYou:
            [.init(kind: .needsYou, rows: needsYou)]
        case .done:
            [.init(kind: .done, rows: done)]
        case .snoozed:
            [.init(kind: .snoozed, rows: snoozed)]
        }
        return sections.filter { !$0.rows.isEmpty }
    }

    /// The segments this Inbox offers beside the list: Done only while a listed
    /// machine takes it, and Snoozed when it has rows.
    var segments: [AidenInboxSegment] {
        var offered: [AidenInboxSegment] = [.all, .needsYou]
        if supportsTriage {
            offered.append(.done)
            if !snoozed.isEmpty { offered.append(.snoozed) }
        }
        return offered
    }

    /// `needsYouCount` without the rows already answered from their card, which
    /// stop needing the person before their machine's next list says so.
    func needsYouCount(excluding answered: Set<AidenHostObjectID>) -> Int {
        guard !answered.isEmpty else { return needsYouCount }
        let handled = needsYou.lazy.filter { answered.contains($0.id) }.count
        return max(0, needsYouCount - handled)
    }

    /// The Needs you rows answered from their card that still show the
    /// version the answer was for. A row whose machine lists a newer turn,
    /// prompt or state needs the person again, whatever this phone answered
    /// before.
    func answeredRows(_ answered: [AidenHostObjectID: String]) -> Set<AidenHostObjectID> {
        guard !answered.isEmpty else { return [] }
        return Set(needsYou.compactMap { row in
            guard let version = answered[row.id], case .chat(let summary, _) = row.content,
                  summary.inboxPromptVersion == version else { return nil }
            return row.id
        })
    }
}

extension AidenChatSummary {
    /// The version of a row an Inbox card reads and answers: a new turn,
    /// prompt or state on the row is a new one.
    var inboxPromptVersion: String {
        "\(revision)|\(displayRowState.rawValue)|\(updatedAt.timeIntervalSince1970)"
    }
}
