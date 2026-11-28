import Foundation

/// The segments over the Inbox filter of the Chats tab
/// (docs/plans/ios-new-direction/t1a-shell.md §2): everything, only what
/// waits on the person, or what they marked Done.
enum AidenInboxSegment: String, CaseIterable, Identifiable, Hashable, Sendable {
    case all
    case needsYou
    case done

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
    }

    let kind: Kind
    let rows: [AidenUnifiedInboxRow]

    var id: String { kind.rawValue }

    /// The Inbox section this run is, for its usual heading. Done has none.
    var inboxSection: AidenInboxSection? {
        switch kind {
        case .needsYou: .needsYou
        case .updates: .updates
        case .earlier: .earlier
        case .done: nil
        }
    }

    var title: String { inboxSection?.title ?? String(localized: "Done") }
}

extension AidenUnifiedInbox {
    /// The sections a segment lists, leaving out any with no rows. All is the
    /// Inbox as it always was; the other two are a slice of it.
    func sections(for segment: AidenInboxSegment) -> [AidenInboxListSection] {
        let sections: [AidenInboxListSection] = switch segment {
        case .all:
            [.init(kind: .needsYou, rows: needsYou), .init(kind: .updates, rows: updates), .init(kind: .earlier, rows: earlier)]
        case .needsYou:
            [.init(kind: .needsYou, rows: needsYou)]
        case .done:
            [.init(kind: .done, rows: done)]
        }
        return sections.filter { !$0.rows.isEmpty }
    }

    /// The segments this Inbox offers: Done only while a listed machine takes it.
    var segments: [AidenInboxSegment] {
        AidenInboxSegment.allCases.filter { $0 != .done || supportsTriage }
    }

    /// `needsYouCount` without the rows already answered from their card, which
    /// stop needing the person before their machine's next list says so.
    func needsYouCount(excluding answered: Set<AidenHostObjectID>) -> Int {
        guard !answered.isEmpty else { return needsYouCount }
        let handled = needsYou.lazy.filter { answered.contains($0.id) }.count
        return max(0, needsYouCount - handled)
    }
}
