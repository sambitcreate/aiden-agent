import Foundation

/// Reading a workspace's Git review. A saved review shows while the Mac is
/// away; only one the Mac just sent has the snapshot a commit names.
struct AidenGitReviewMachine: Equatable, Sendable {
    typealias ReadID = Int

    enum Source: Equatable, Sendable {
        case saved
        case live(snapshotId: String?, AidenGitCapability?)
    }

    enum Settled: Equatable, Sendable {
        case unread
        case shown(AidenGitReview, Source, failure: String?)
        case failed(String)
    }

    enum State: Equatable, Sendable {
        case settled(Settled)
        case reading(ReadID, over: Settled)
    }

    enum Event: Equatable, Sendable {
        case refresh
        /// Something changed on the Mac, so a read already out may be older.
        case reread
        case foundSaved(AidenGitReview)
        case answered(ReadID, AidenGitReview, snapshotId: String?, AidenGitCapability?)
        case failed(ReadID, String)
        case cancelled(ReadID)
        case unreachable(String)
    }

    enum Effect: Equatable, Sendable {
        case read(ReadID)
        /// The Mac refused what the saved copy shows.
        case forgetSaved
    }

    private(set) var state: State = .settled(.unread)
    private var lastRead: ReadID = 0

    var settled: Settled {
        switch state {
        case .settled(let settled), .reading(_, let settled): settled
        }
    }

    var isReading: Bool {
        if case .reading = state { return true }
        return false
    }

    var review: AidenGitReview? {
        if case .shown(let review, _, _) = settled { return review }
        return nil
    }

    var snapshotId: String? {
        if case .shown(_, .live(let id, _), _) = settled { return id }
        return nil
    }

    var capability: AidenGitCapability? {
        if case .shown(_, .live(_, let capability), _) = settled { return capability }
        return nil
    }

    /// Why the last read failed. Nothing is said while another is out.
    var failure: String? {
        guard !isReading else { return nil }
        return switch settled {
        case .unread: nil
        case .shown(_, _, let failure): failure
        case .failed(let message): message
        }
    }

    func isCurrent(_ id: ReadID) -> Bool {
        if case .reading(id, _) = state { return true }
        return false
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch event {
        case .refresh:
            return isReading ? [] : begin()

        case .reread:
            return begin()

        case .foundSaved(let review):
            guard self.review == nil else { return [] }
            replaceSettled(.shown(review, .saved, failure: nil))
            return []

        case .answered(let id, let review, let snapshotId, let capability):
            guard isCurrent(id) else { return [] }
            state = .settled(.shown(review, .live(snapshotId: snapshotId, capability), failure: nil))
            return []

        case .failed(let id, let message):
            guard isCurrent(id) else { return [] }
            switch settled {
            case .unread, .failed:
                state = .settled(.failed(message))
                return []
            case .shown(let review, .live(let snapshotId, let capability), _):
                state = .settled(.shown(review, .live(snapshotId: snapshotId, capability), failure: message))
                return []
            case .shown(_, .saved, _):
                state = .settled(.failed(message))
                return [.forgetSaved]
            }

        case .cancelled(let id):
            if isCurrent(id) { state = .settled(settled) }
            return []

        case .unreachable(let message):
            switch settled {
            case .unread, .failed: replaceSettled(.failed(message))
            case .shown(let review, let source, _): replaceSettled(.shown(review, source, failure: message))
            }
            return []
        }
    }

    private mutating func begin() -> [Effect] {
        lastRead += 1
        state = .reading(lastRead, over: settled)
        return [.read(lastRead)]
    }

    private mutating func replaceSettled(_ settled: Settled) {
        switch state {
        case .settled: state = .settled(settled)
        case .reading(let id, _): state = .reading(id, over: settled)
        }
    }
}
