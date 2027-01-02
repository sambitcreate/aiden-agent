import Foundation

enum AidenWorkspaceFileKind: String, Codable, Sendable {
    case file
    case directory
    case symlink
}

struct AidenWorkspaceFileEntry: Codable, Identifiable, Equatable, Sendable {
    let id: String
    let displayPath: String
    let name: String
    let kind: AidenWorkspaceFileKind
    let size: Int?
    let language: String?
}

struct AidenWorkspaceFileIndex: Codable, Equatable, Sendable {
    let snapshotId: String
    let entries: [AidenWorkspaceFileEntry]
    let truncated: Bool
    let maxEntries: Int
    let maxDepth: Int
    var directoryPath: String? = nil
    var nextCursor: String? = nil
}

extension AidenWorkspaceFileIndex {
    /// Replaces a superseded file handle (for example after a lazy save
    /// rotated it) so reopening or reloading the entry uses the live handle.
    func rebinding(fileID: String, to newID: String) -> AidenWorkspaceFileIndex {
        guard fileID != newID else { return self }
        var copy = AidenWorkspaceFileIndex(
            snapshotId: snapshotId,
            entries: entries.map { entry in
                guard entry.id == fileID else { return entry }
                return AidenWorkspaceFileEntry(
                    id: newID, displayPath: entry.displayPath, name: entry.name,
                    kind: entry.kind, size: entry.size, language: entry.language
                )
            },
            truncated: truncated, maxEntries: maxEntries, maxDepth: maxDepth
        )
        copy.directoryPath = directoryPath
        copy.nextCursor = nextCursor
        return copy
    }
}

struct AidenWorkspaceFileDocument: Codable, Equatable, Sendable {
    let id: String
    let displayPath: String
    let content: String
    let version: String
    let truncated: Bool
    let warning: String?
}

enum AidenGitFileStatus: String, Codable, Sendable {
    case added, modified, deleted, renamed, untracked, conflicted
}

struct AidenGitFile: Codable, Identifiable, Equatable, Sendable {
    let id: String
    let displayPath: String
    let status: AidenGitFileStatus
    let staged: Bool?
    let additions: Int?
    let deletions: Int?
}

struct AidenGitCapability: Codable, Equatable, Sendable {
    let allowed: Bool
    let reason: String?
}

struct AidenGitReview: Codable, Equatable, Sendable {
    let kind: String
    let branch: String
    let uncommitted: Int
    let files: [AidenGitFile]
}

struct AidenGitDiff: Codable, Identifiable, Equatable, Sendable {
    let kind: String
    let displayPath: String
    let diff: String
    let truncated: Bool

    var id: String { displayPath }
}

struct AidenGitBranches: Codable, Equatable, Sendable {
    let kind: String
    let current: String
    let branches: [String]
    /// The repository has no commits yet; `branches` still lists its current branch.
    var unborn: Bool? = nil
}

struct AidenGitComparison: Codable, Equatable, Sendable {
    let kind: String
    let comparisonId: String
    let base: String
    let head: String
    let files: [AidenGitFile]
}

struct AidenGitPushCapability: Codable, Equatable, Sendable {
    let kind: String
    let allowed: Bool
    let reason: String?
    let remote: String?
    let branch: String?
}

struct AidenGitWorktree: Codable, Identifiable, Equatable, Sendable {
    let id: String
    let name: String
    let branch: String
    let managed: Bool
}

struct AidenGitWorktrees: Codable, Equatable, Sendable {
    let kind: String
    let worktrees: [AidenGitWorktree]
}

struct AidenGitMutation: Codable, Equatable, Sendable {
    let kind: String
    let message: String
    let branch: String?
    let commitId: String?
    let workspaceId: String?
    let warning: String?
}

enum AidenGitProjection: Decodable, Equatable, Sendable {
    case review(AidenGitReview)
    case diff(AidenGitDiff)
    case branches(AidenGitBranches)
    case comparison(AidenGitComparison)
    case pushCapability(AidenGitPushCapability)
    case worktrees(AidenGitWorktrees)
    case mutation(AidenGitMutation)

    private enum CodingKeys: String, CodingKey { case kind }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        switch try values.decode(String.self, forKey: .kind) {
        case "review": self = .review(try AidenGitReview(from: decoder))
        case "diff": self = .diff(try AidenGitDiff(from: decoder))
        case "branches": self = .branches(try AidenGitBranches(from: decoder))
        case "comparison": self = .comparison(try AidenGitComparison(from: decoder))
        case "push-capability": self = .pushCapability(try AidenGitPushCapability(from: decoder))
        case "worktrees": self = .worktrees(try AidenGitWorktrees(from: decoder))
        case "mutation": self = .mutation(try AidenGitMutation(from: decoder))
        default: throw AidenRemoteClientError.invalidResponse
        }
    }
}

enum AidenGitOperationStatus: String, Codable, Sendable {
    case snapshot, accepted, running, succeeded, failed, conflict
}

struct AidenGitResult: Decodable, Equatable, Sendable {
    let operationId: String
    let status: AidenGitOperationStatus
    let snapshotId: String?
    let capability: AidenGitCapability?
    let result: AidenGitProjection?
}

struct AidenGitDiffRequest: Encodable { let snapshotId: String; let fileId: String }
struct AidenGitCreateBranchRequest: Encodable {
    let name: String
    let startPoint: String
    let confirmedForeground = true
}
struct AidenGitCheckoutRequest: Encodable {
    let branch: String
    let snapshotId: String
    let confirmedForeground = true
}
struct AidenGitCommitRequest: Encodable {
    let snapshotId: String
    let message: String
    let scope: String
    let confirmedForeground = true
}
struct AidenGitPushRequest: Encodable {
    let snapshotId: String
    let remote: String
    let branch: String
    let confirmedForeground = true
}
struct AidenGitCompareRequest: Encodable { let baseRef: String }
struct AidenGitComparisonDiffRequest: Encodable { let comparisonId: String; let fileId: String }
struct AidenGitCreateWorktreeRequest: Encodable {
    let branch: String
    let name: String
    let confirmedForeground = true
}
struct AidenForegroundConfirmation: Encodable { let confirmedForeground = true }
struct AidenWorkspaceFileWriteRequest: Encodable { let content: String; let expectedVersion: String }

enum AidenWorkspaceEnvironmentValidation {
    static func opaqueFileID(_ value: String) -> Bool {
        value.range(of: #"^file_[A-Za-z0-9_-]{43}$"#, options: .regularExpression) != nil
    }

    static func safeDisplayPath(_ value: String) -> Bool {
        !value.isEmpty && !value.hasPrefix("/") && !value.split(separator: "/", omittingEmptySubsequences: false).contains("..")
    }

    static func validated(_ index: AidenWorkspaceFileIndex) throws -> AidenWorkspaceFileIndex {
        guard index.maxEntries == 4_000,
              index.maxDepth == 20,
              index.entries.count <= index.maxEntries,
              index.entries.allSatisfy({ entry in
                  opaqueFileID(entry.id) && safeDisplayPath(entry.displayPath) && !entry.name.isEmpty
              }) else {
            throw AidenRemoteClientError.invalidResponse
        }
        return index
    }

    static func validatedPage(_ index: AidenWorkspaceFileIndex) throws -> AidenWorkspaceFileIndex {
        guard let directory = index.directoryPath,
              directory.isEmpty || safeDisplayPath(directory), index.entries.count <= 200,
              index.nextCursor == nil || index.nextCursor!.range(of: "^cur_[A-Za-z0-9_-]{43}$", options: .regularExpression) != nil,
              Set(index.entries.map(\.displayPath)).count == index.entries.count,
              index.entries.allSatisfy({ $0.displayPath.split(separator: "/").dropLast().joined(separator: "/") == directory }) else {
            throw AidenRemoteClientError.invalidResponse
        }
        return try validated(index)
    }

    static func validated(_ document: AidenWorkspaceFileDocument, expectedID: String) throws -> AidenWorkspaceFileDocument {
        guard document.id == expectedID,
              opaqueFileID(document.id),
              safeDisplayPath(document.displayPath),
              !document.version.isEmpty,
              !document.truncated else {
            throw AidenRemoteClientError.invalidResponse
        }
        return document
    }

    /// Lazy saves install a new inode, so the Mac returns a fresh opaque handle.
    /// Bind the response to the requested file by path instead of by handle.
    static func validatedSave(_ document: AidenWorkspaceFileDocument, expectedDisplayPath: String) throws -> AidenWorkspaceFileDocument {
        guard document.displayPath == expectedDisplayPath else {
            throw AidenRemoteClientError.invalidResponse
        }
        return try validated(document, expectedID: document.id)
    }

    static func validated(_ git: AidenGitResult) throws -> AidenGitResult {
        guard git.operationId.hasPrefix("op_"), git.operationId.count <= 128 else {
            throw AidenRemoteClientError.invalidResponse
        }
        let validFiles: ([AidenGitFile]) -> Bool = { files in
            files.count <= 4_000 && files.allSatisfy {
                opaqueFileID($0.id) && safeDisplayPath($0.displayPath)
            }
        }
        switch git.result {
        case .review(let review):
            guard git.snapshotId != nil, validFiles(review.files), review.uncommitted >= 0 else {
                throw AidenRemoteClientError.invalidResponse
            }
        case .diff(let diff):
            guard git.snapshotId != nil, safeDisplayPath(diff.displayPath), diff.diff.count <= 2_000_000 else {
                throw AidenRemoteClientError.invalidResponse
            }
        case .branches:
            guard git.snapshotId != nil else { throw AidenRemoteClientError.invalidResponse }
        case .comparison(let comparison):
            guard git.snapshotId == comparison.comparisonId, validFiles(comparison.files) else {
                throw AidenRemoteClientError.invalidResponse
            }
        case .pushCapability:
            guard git.snapshotId != nil else { throw AidenRemoteClientError.invalidResponse }
        case .worktrees(let worktrees):
            guard worktrees.worktrees.allSatisfy({ !$0.id.isEmpty && !$0.name.isEmpty && !$0.branch.isEmpty }) else {
                throw AidenRemoteClientError.invalidResponse
            }
        case .mutation, .none:
            break
        }
        return git
    }
}

/// Tree visibility depends only on downloaded entries; search never initiates I/O.
enum AidenWorkspaceFileTree {
    static func visible(_ entries: [AidenWorkspaceFileEntry], expanded: Set<String>, search: String) -> [AidenWorkspaceFileEntry] {
        let groups = Dictionary(grouping: entries) { entry in
            entry.displayPath.split(separator: "/").dropLast().joined(separator: "/")
        }
        var matchingPaths = Set<String>()
        if !search.isEmpty {
            for entry in entries where entry.displayPath.localizedCaseInsensitiveContains(search) {
                let parts = entry.displayPath.split(separator: "/")
                for count in 1...parts.count { matchingPaths.insert(parts.prefix(count).joined(separator: "/")) }
            }
        }
        var result: [AidenWorkspaceFileEntry] = []
        func visit(_ parent: String, depth: Int) {
            guard depth <= 20 else { return }
            let children = (groups[parent] ?? []).sorted {
                if ($0.kind == .directory) != ($1.kind == .directory) { return $0.kind == .directory }
                return $0.name.localizedStandardCompare($1.name) == .orderedAscending
            }
            for entry in children {
                guard search.isEmpty || matchingPaths.contains(entry.displayPath) else { continue }
                result.append(entry)
                if expanded.contains(entry.displayPath) || !search.isEmpty { visit(entry.displayPath, depth: depth + 1) }
            }
        }
        visit("", depth: 0)
        return result
    }
}

enum AidenWorkspaceSourcePreview {
    static func lines(_ content: String) -> [String] {
        let rows = content.components(separatedBy: "\n")
        var result = rows.prefix(2_000).map { String($0.prefix(2_000)) + ($0.count > 2_000 ? " … [line clipped]" : "") }
        if rows.count > 2_000 { result.append("Preview limited to 2,000 lines. Choose Edit to view the full document.") }
        return result
    }
}

/// Whether a workspace file opens as a rendered page or as its source. A
/// truncated file opens on Source, so half a page never passes for the whole.
enum AidenWorkspaceHTMLPreview {
    enum Mode: Equatable {
        case preview, source
    }

    static func isHTML(_ displayPath: String) -> Bool {
        let fileExtension = (displayPath as NSString).pathExtension.lowercased()
        return fileExtension == "html" || fileExtension == "htm"
    }

    static func canPreview(_ document: AidenWorkspaceFileDocument) -> Bool {
        isHTML(document.displayPath) && !document.truncated
    }

    static func initialMode(for document: AidenWorkspaceFileDocument) -> Mode {
        canPreview(document) ? .preview : .source
    }
}

/// Markdown preview policy for `.md` / `.markdown` workspace files.
/// Truncated files and explicit `file:line` jumps open in Source.
enum AidenWorkspaceMarkdownPreview {
    static func isMarkdown(_ displayPath: String) -> Bool {
        let fileExtension = (displayPath as NSString).pathExtension.lowercased()
        return fileExtension == "md" || fileExtension == "markdown"
    }

    static func canPreview(_ document: AidenWorkspaceFileDocument) -> Bool {
        isMarkdown(document.displayPath) && !document.truncated
    }

    static func isPreviewable(_ displayPath: String) -> Bool {
        AidenWorkspaceHTMLPreview.isHTML(displayPath) || isMarkdown(displayPath)
    }

    static func canPreviewAny(_ document: AidenWorkspaceFileDocument) -> Bool {
        AidenWorkspaceHTMLPreview.canPreview(document) || canPreview(document)
    }

    static func initialMode(
        for document: AidenWorkspaceFileDocument,
        targetLine: Int? = nil
    ) -> AidenWorkspaceHTMLPreview.Mode {
        guard targetLine == nil else { return .source }
        return canPreviewAny(document) ? .preview : .source
    }
}

/// Parsed workspace-relative file target, carrying the clean `./relative`
/// reference expected by the Mac plus an optional 1-based line number.
struct AidenWorkspaceFileTarget: Equatable, Sendable {
    let reference: String
    let path: String
    let line: Int?
}

/// Only explicit workspace-relative references are eligible. Absolute/home paths
/// are never sent to the Mac or handed to another application.
enum AidenWorkspaceFileLink {
    static let maximumLineNumber = 1_000_000

    static func path(_ raw: String) -> String? {
        guard raw.hasPrefix("./"), let decoded = raw.removingPercentEncoding,
              !decoded.contains("\\"), !decoded.contains("?"), !decoded.contains("#"),
              !decoded.contains(":"), decoded.utf8.count <= 4_096,
              !decoded.unicodeScalars.contains(where: { $0.value < 32 || $0.value == 127 }) else { return nil }
        let path = String(decoded.dropFirst(2))
        let parts = path.split(separator: "/", omittingEmptySubsequences: false)
        guard !parts.isEmpty, parts.count <= 21, parts.allSatisfy({ !$0.isEmpty && $0 != "." && $0 != ".." }) else { return nil }
        return path
    }

    /// Parses `./path/to/file.swift`, `./path/to/file.swift:42`,
    /// `./path/to/file.swift:42:10`, or `./path/to/file.swift#L42` into a safe
    /// workspace reference and optional 1-based line number.
    static func parse(_ raw: String) -> AidenWorkspaceFileTarget? {
        if let cleanPath = path(raw) {
            return AidenWorkspaceFileTarget(reference: raw, path: cleanPath, line: nil)
        }
        guard raw.hasPrefix("./") else { return nil }

        // Support `#L42` (or `#L42-L50`) fragments.
        if let hashIndex = raw.firstIndex(of: "#") {
            let base = String(raw[..<hashIndex])
            let fragment = raw[raw.index(after: hashIndex)...]
            guard let cleanPath = path(base),
                  let line = parseHashLine(fragment) else { return nil }
            return AidenWorkspaceFileTarget(reference: base, path: cleanPath, line: line)
        }

        // Support `:42` or `:42:10` line/column suffixes.
        if let colonIndex = raw.firstIndex(of: ":") {
            let base = String(raw[..<colonIndex])
            let suffix = raw[raw.index(after: colonIndex)...]
            guard let cleanPath = path(base),
                  let line = parseColonLine(suffix) else { return nil }
            return AidenWorkspaceFileTarget(reference: base, path: cleanPath, line: line)
        }

        return nil
    }

    private static func parseHashLine(_ fragment: Substring) -> Int? {
        let lower = fragment.lowercased()
        guard lower.hasPrefix("l") else { return nil }
        let rest = lower.dropFirst()
        let digits = rest.prefix(while: { $0.isASCII && $0.isNumber })
        guard !digits.isEmpty else { return nil }
        let trailing = rest.dropFirst(digits.count)
        if !trailing.isEmpty {
            // Optional range suffix `-l50`
            guard trailing.hasPrefix("-l") else { return nil }
            let endDigits = trailing.dropFirst(2)
            guard !endDigits.isEmpty, endDigits.allSatisfy({ $0.isASCII && $0.isNumber }) else { return nil }
        }
        return validLineNumber(digits)
    }

    private static func parseColonLine(_ suffix: Substring) -> Int? {
        let parts = suffix.split(separator: ":", omittingEmptySubsequences: false)
        guard parts.count == 1 || parts.count == 2 else { return nil }
        guard parts.allSatisfy({ !$0.isEmpty && $0.allSatisfy({ $0.isASCII && $0.isNumber }) }) else { return nil }
        return validLineNumber(parts[0])
    }

    private static func validLineNumber(_ digits: Substring) -> Int? {
        guard digits.count <= 7, let value = Int(digits), value >= 1, value <= maximumLineNumber else { return nil }
        return value
    }
}
