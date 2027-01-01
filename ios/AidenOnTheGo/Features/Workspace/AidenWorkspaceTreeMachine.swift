import Foundation

/// How far one folder's children have been read. A folder with no entry hasn't
/// been asked for.
enum AidenWorkspaceFolderPage: Equatable, Sendable {
    typealias Token = Int

    case loading(Token)
    case partial(cursor: String)
    case loadingMore(Token, cursor: String)
    case complete

    var isLoading: Bool {
        switch self {
        case .loading, .loadingMore: true
        case .partial, .complete: false
        }
    }

    var isLoaded: Bool {
        switch self {
        case .loading: false
        case .partial, .loadingMore, .complete: true
        }
    }

    var cursor: String? {
        switch self {
        case .partial(let cursor), .loadingMore(_, let cursor): cursor
        case .loading, .complete: nil
        }
    }

    fileprivate var token: Token? {
        switch self {
        case .loading(let token), .loadingMore(let token, _): token
        case .partial, .complete: nil
        }
    }
}

/// A workspace's file tree: the last one read, whether it is the Mac's own or a
/// saved copy, and how far each of its folders has been read. A new tree
/// replaces every folder, because the handles in the old one no longer open.
struct AidenWorkspaceTreeMachine: Equatable, Sendable {
    typealias Token = Int
    static let maximumEntries = 4_000

    enum Source: Equatable, Sendable {
        case live
        case saved
    }

    enum Contents: Equatable, Sendable {
        case none
        /// `version` changes with the entries, so nobody compares thousands.
        case tree(AidenWorkspaceFileIndex, version: Token, Source)

        static func == (lhs: Contents, rhs: Contents) -> Bool {
            switch (lhs, rhs) {
            case (.none, .none): true
            case (.tree(_, let a, let x), .tree(_, let b, let y)): a == b && x == y
            case (.none, .tree), (.tree, .none): false
            }
        }
    }

    enum Read: Equatable, Sendable {
        case idle
        case reading(Token)
    }

    struct State: Equatable, Sendable {
        var contents: Contents = .none
        var folders: [String: AidenWorkspaceFolderPage] = [:]
        var read: Read = .idle
    }

    enum Event: Equatable, Sendable {
        case load
        /// A handle in the tree no longer opens anything, so none of it stands.
        case discard
        case readSavedCopy(Token, AidenWorkspaceFileIndex)
        case readLive(Token, AidenWorkspaceFileIndex)
        case readFailed(Token)
        case readCancelled(Token)
        case loadPage(folder: String)
        case pageRead(Token, folder: String, AidenWorkspaceFileIndex)
        case pageFailed(Token, folder: String)
        case rebind(from: String, to: String)
    }

    enum Effect: Equatable, Sendable {
        case read(Token)
        case readPage(Token, cursor: String?)
        case closeAllFolders
        case closeFolder(String)
        case keep(AidenWorkspaceFileIndex)
        case sayTreeIsFull
    }

    private(set) var state = State()
    private var lastToken: Token = 0

    var index: AidenWorkspaceFileIndex? {
        if case .tree(let index, _, _) = state.contents { return index }
        return nil
    }

    var version: Token {
        if case .tree(_, let version, _) = state.contents { return version }
        return 0
    }

    var isReading: Bool { state.read != .idle }

    /// A saved tree can be looked at but not opened further. While the live one
    /// is on its way that isn't said yet.
    var isSavedCopy: Bool {
        if case .tree(_, _, .saved) = state.contents { return !isReading }
        return false
    }

    func isCurrent(_ token: Token) -> Bool { state.read == .reading(token) }

    func isCurrent(_ token: Token, folder: String) -> Bool { state.folders[folder]?.token == token }

    mutating func handle(_ event: Event) -> [Effect] {
        switch event {
        case .load:
            guard !isReading else { return [] }
            let token = next()
            state.read = .reading(token)
            return [.read(token)]

        case .discard:
            state.contents = .none
            state.folders = [:]
            guard !isReading else { return [.closeAllFolders] }
            let token = next()
            state.read = .reading(token)
            return [.closeAllFolders, .read(token)]

        case .readSavedCopy(let token, let index):
            guard isCurrent(token), state.contents == .none else { return [] }
            state.contents = .tree(index, version: next(), .saved)
            return []

        case .readLive(let token, let index):
            guard isCurrent(token) else { return [] }
            state.read = .idle
            state.contents = .tree(index, version: next(), .live)
            state.folders = ["": index.nextCursor.map { .partial(cursor: $0) } ?? .complete]
            return [.closeAllFolders, .keep(index)]

        case .readFailed(let token):
            guard isCurrent(token) else { return [] }
            state.read = .idle
            if case .tree(let index, let version, _) = state.contents {
                state.contents = .tree(index, version: version, .saved)
            }
            return []

        case .readCancelled(let token):
            if isCurrent(token) { state.read = .idle }
            return []

        case .loadPage(let folder):
            guard !isReading, case .tree(_, _, .live) = state.contents else {
                AidenMachineTrace.refused(event, in: state.read, by: Self.self)
                return []
            }
            switch state.folders[folder] {
            case nil:
                let token = next()
                state.folders[folder] = .loading(token)
                return [.readPage(token, cursor: nil)]
            case .partial(let cursor):
                let token = next()
                state.folders[folder] = .loadingMore(token, cursor: cursor)
                return [.readPage(token, cursor: cursor)]
            case .loading, .loadingMore, .complete:
                return []
            }

        case .pageRead(let token, let folder, let page):
            guard isCurrent(token, folder: folder), case .tree(let index, _, let source) = state.contents else { return [] }
            let known = Set(index.entries.map(\.displayPath))
            let additions = page.entries.filter { !known.contains($0.displayPath) }
            guard index.entries.count + additions.count <= Self.maximumEntries else {
                giveUp(folder)
                return [.sayTreeIsFull]
            }
            let joined = AidenWorkspaceFileIndex(
                snapshotId: index.snapshotId, entries: index.entries + additions,
                truncated: index.truncated || page.truncated, maxEntries: Self.maximumEntries, maxDepth: 20, directoryPath: ""
            )
            state.contents = .tree(joined, version: next(), source)
            state.folders[folder] = page.nextCursor.map { .partial(cursor: $0) } ?? .complete
            return [.keep(joined)]

        case .pageFailed(let token, let folder):
            guard isCurrent(token, folder: folder) else { return [] }
            giveUp(folder)
            return state.folders[folder] == nil ? [.closeFolder(folder)] : []

        case .rebind(let old, let new):
            guard case .tree(let index, _, let source) = state.contents else { return [] }
            let rebound = index.rebinding(fileID: old, to: new)
            guard rebound != index else { return [] }
            state.contents = .tree(rebound, version: next(), source)
            return [.keep(rebound)]
        }
    }

    /// Back to before the page was asked for.
    private mutating func giveUp(_ folder: String) {
        state.folders[folder] = state.folders[folder]?.cursor.map { .partial(cursor: $0) }
    }

    private mutating func next() -> Token {
        lastToken += 1
        return lastToken
    }
}
