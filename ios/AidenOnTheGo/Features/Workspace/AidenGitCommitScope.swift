import Foundation

/// What a commit from the phone takes. The computer commits a reviewed
/// snapshot whole, either every change in it or only what is already staged,
/// so the review page's marks follow this choice rather than picking files one
/// by one.
enum AidenGitCommitScope: String, CaseIterable, Identifiable, Sendable {
    case all
    case staged

    var id: String { rawValue }

    var title: String {
        switch self {
        case .all: String(localized: "All current changes")
        case .staged: String(localized: "Staged changes only")
        }
    }

    var stagedOnly: Bool { self == .staged }

    /// Only staged files can be committed on their own; with none staged the
    /// choice falls back to every change, so the page never offers a commit
    /// of nothing.
    static func resolved(_ scope: AidenGitCommitScope, for files: [AidenGitFile]) -> AidenGitCommitScope {
        scope == .staged && !hasStagedFiles(files) ? .all : scope
    }

    static func hasStagedFiles(_ files: [AidenGitFile]) -> Bool {
        files.contains { $0.staged == true }
    }

    /// The ids of the files a commit in this scope takes.
    func includedIds(in files: [AidenGitFile]) -> Set<String> {
        switch Self.resolved(self, for: files) {
        case .all: Set(files.map(\.id))
        case .staged: Set(files.filter { $0.staged == true }.map(\.id))
        }
    }

    /// The footnote under the files when some are left out, or nil when the
    /// commit takes them all.
    func notice(for files: [AidenGitFile]) -> String? {
        let included = includedIds(in: files).count
        guard included < files.count else { return nil }
        let left = files.count - included
        return left == 1
            ? String(localized: "1 unstaged file is left out. Change this in More.")
            : String(localized: "\(left) unstaged files are left out. Change this in More.")
    }
}

extension AidenGitReviewFile {
    init(_ file: AidenGitFile) {
        self.init(
            id: file.id,
            path: file.displayPath,
            change: Change(file.status),
            additions: file.additions,
            deletions: file.deletions
        )
    }
}

extension AidenGitReviewFile.Change {
    init(_ status: AidenGitFileStatus) {
        switch status {
        case .added: self = .added
        case .modified: self = .modified
        case .deleted: self = .deleted
        case .renamed: self = .renamed
        case .untracked: self = .untracked
        case .conflicted: self = .conflicted
        }
    }
}
