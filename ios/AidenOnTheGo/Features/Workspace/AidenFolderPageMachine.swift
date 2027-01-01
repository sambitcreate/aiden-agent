import Foundation

/// Reading one folder on the computer, a page at a time. What was read stays
/// while more is asked for, and when that fails.
struct AidenFolderPageMachine: Equatable, Sendable {
    typealias ReadID = Int

    enum More: Equatable, Sendable {
        case idle
        case reading(ReadID)
        case failed(String)
    }

    enum State: Equatable, Sendable {
        case unread
        case reading(ReadID)
        case shown(AidenBrowserPage, more: More)
        case failed(String)
    }

    enum Event: Equatable, Sendable {
        /// The folder came on screen, or the person tried again.
        case load
        case loadMore
        case answered(ReadID, AidenBrowserPage)
        case failed(ReadID, String)
        case cancelled(ReadID)
    }

    enum Effect: Equatable, Sendable {
        case read(ReadID, cursor: String?)
    }

    private(set) var state: State = .unread
    private var lastRead: ReadID = 0

    var isReading: Bool {
        switch state {
        case .reading, .shown(_, more: .reading): true
        case .unread, .failed, .shown(_, more: .idle), .shown(_, more: .failed): false
        }
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (event, state) {
        case (.load, .unread), (.load, .failed), (.load, .reading):
            lastRead += 1
            state = .reading(lastRead)
            return [.read(lastRead, cursor: nil)]

        case (.load, .shown):
            return []

        case (.loadMore, .shown(let page, more: .idle)), (.loadMore, .shown(let page, more: .failed)):
            guard let cursor = page.nextCursor else { return [] }
            lastRead += 1
            state = .shown(page, more: .reading(lastRead))
            return [.read(lastRead, cursor: cursor)]

        case (.loadMore, .shown(_, more: .reading)):
            return []

        case (.loadMore, .unread), (.loadMore, .reading), (.loadMore, .failed):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []

        case (.answered(let id, let page), .reading(let current)) where id == current:
            state = .shown(page, more: .idle)
            return []

        case (.answered(let id, let next), .shown(let page, more: .reading(let current))) where id == current:
            state = .shown(
                AidenBrowserPage(
                    rootId: page.rootId, label: page.label, breadcrumbs: page.breadcrumbs,
                    entries: page.entries + next.entries, nextCursor: next.nextCursor
                ),
                more: .idle
            )
            return []

        case (.failed(let id, let message), .reading(let current)) where id == current:
            state = .failed(message)
            return []

        case (.failed(let id, let message), .shown(let page, more: .reading(let current))) where id == current:
            state = .shown(page, more: .failed(message))
            return []

        case (.cancelled(let id), .reading(let current)) where id == current:
            state = .unread
            return []

        case (.cancelled(let id), .shown(let page, more: .reading(let current))) where id == current:
            state = .shown(page, more: .idle)
            return []

        case (.answered, .unread), (.answered, .reading), (.answered, .shown), (.answered, .failed),
             (.failed, .unread), (.failed, .reading), (.failed, .shown), (.failed, .failed),
             (.cancelled, .unread), (.cancelled, .reading), (.cancelled, .shown), (.cancelled, .failed):
            return []
        }
    }
}
