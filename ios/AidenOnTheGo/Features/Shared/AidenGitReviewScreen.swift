import SwiftUI

/// A changed file on the Git review page.
struct AidenGitReviewFile: Identifiable, Equatable, Sendable {
    enum Change: Sendable {
        case added, modified, deleted, renamed

        var symbol: String {
            switch self {
            case .added: "plus"
            case .modified: "pencil"
            case .deleted: "minus"
            case .renamed: "arrow.right"
            }
        }

        var title: LocalizedStringKey {
            switch self {
            case .added: "Added"
            case .modified: "Modified"
            case .deleted: "Deleted"
            case .renamed: "Renamed"
            }
        }
    }

    var id: String { path }
    let path: String
    let change: Change
    let additions: Int
    let deletions: Int
}

/// The Git review page's layout: the branch, the changed files each with a
/// checkbox that includes it in the commit, a commit message, and Commit
/// pinned at the bottom. The client lane owns loading and committing; this
/// skeleton only lays the page out and reports what the person chose.
struct AidenGitReviewScreen: View {
    let branch: String
    let files: [AidenGitReviewFile]
    @Binding var included: Set<String>
    @Binding var message: String
    var isLoading = false
    var isCommitting = false
    var onOpenFile: ((AidenGitReviewFile) -> Void)?
    let onCommit: () -> Void

    @Environment(\.aidenPalette) private var palette

    init(
        branch: String,
        files: [AidenGitReviewFile],
        included: Binding<Set<String>>,
        message: Binding<String>,
        isLoading: Bool = false,
        isCommitting: Bool = false,
        onOpenFile: ((AidenGitReviewFile) -> Void)? = nil,
        onCommit: @escaping () -> Void
    ) {
        self.branch = branch
        self.files = files
        _included = included
        _message = message
        self.isLoading = isLoading
        self.isCommitting = isCommitting
        self.onOpenFile = onOpenFile
        self.onCommit = onCommit
    }

    /// Commit needs a message and at least one included file.
    static func canCommit(message: String, included: Set<String>, files: [AidenGitReviewFile]) -> Bool {
        !message.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            && files.contains { included.contains($0.path) }
    }

    var body: some View {
        let chosen = files.filter { included.contains($0.path) }
        AidenLargeTitlePage("Review", subtitle: "\(branch)") {
            AidenSettingsSection("Changes") {
                if isLoading {
                    AidenSkeletonRow()
                    AidenSkeletonRow()
                    AidenSkeletonRow()
                } else if files.isEmpty {
                    AidenSettingsRow(icon: "checkmark.circle", title: "Nothing to commit", subtitle: "The working tree is clean.")
                } else {
                    ForEach(files) { file in
                        AidenGitFileRow(file: file, isIncluded: included.contains(file.path), onToggle: { toggle(file) }, onOpen: onOpenFile.map { open in { open(file) } })
                    }
                }
            } trailing: {
                if !files.isEmpty {
                    let summary = AidenRunChangesSummary(chosen.map { AidenRunChangedFile(path: $0.path, additions: $0.additions, deletions: $0.deletions) })
                    AidenLineCounts(additions: summary.additions, deletions: summary.deletions)
                        .aidenType(.footnote)
                }
            }
            AidenSettingsSection("Message") {
                TextField("Describe the change", text: $message, axis: .vertical)
                    .aidenType(.rowValue)
                    .lineLimit(2...6)
                    .foregroundStyle(palette.foreground)
                    .padding(.horizontal, AidenSettingsTokens.rowHPadding)
                    .padding(.vertical, AidenSpacing.m)
                    .frame(minHeight: AidenSettingsTokens.rowMinHeight)
                    .accessibilityLabel("Commit message")
            }
        }
        .aidenBottomActionBar {
            Button(action: onCommit) {
                ZStack {
                    Text(chosen.count == 1 ? "Commit 1 file" : "Commit \(chosen.count) files").opacity(isCommitting ? 0 : 1)
                    if isCommitting { ProgressView().controlSize(.small) }
                }
            }
            .buttonStyle(AidenCapsuleButtonStyle(kind: .primary, fullWidth: true))
            .disabled(isCommitting || !Self.canCommit(message: message, included: included, files: files))
        }
    }

    private func toggle(_ file: AidenGitReviewFile) {
        if included.contains(file.path) { included.remove(file.path) } else { included.insert(file.path) }
    }
}

/// A changed file: a checkbox that includes it, its name and folder, and its
/// line counts. With `onOpen` the name opens the diff; the checkbox is its
/// own button beside it, never inside it.
struct AidenGitFileRow: View {
    let file: AidenGitReviewFile
    let isIncluded: Bool
    let onToggle: () -> Void
    var onOpen: (() -> Void)?

    @Environment(\.aidenPalette) private var palette

    var body: some View {
        HStack(spacing: 0) {
            Button(action: onToggle) {
                Image(systemName: isIncluded ? "checkmark.square.fill" : "square")
                    .aidenType(.rowTitle)
                    .foregroundStyle(isIncluded ? palette.accent : palette.secondary)
                    .frame(width: AidenSettingsTokens.minimumHitSize, height: AidenSettingsTokens.minimumHitSize)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .padding(.leading, AidenSettingsTokens.rowHPadding - AidenSpacing.m)
            .accessibilityLabel(Text("Include \(file.path)"))
            .accessibilityAddTraits(isIncluded ? .isSelected : [])

            if let onOpen {
                Button(action: onOpen) { details.contentShape(Rectangle()) }
                    .buttonStyle(AidenSettingsRowButtonStyle())
                    .accessibilityHint("Shows the diff")
            } else {
                details
            }
        }
        .frame(minHeight: AidenSettingsTokens.rowMinHeight)
        .aidenSeparatorInset(AidenSettingsTokens.rowHPadding + AidenSettingsTokens.minimumHitSize - AidenSpacing.xs)
    }

    private var details: some View {
        HStack(spacing: AidenSpacing.s) {
            VStack(alignment: .leading, spacing: 0) {
                Text(verbatim: (file.path as NSString).lastPathComponent)
                    .aidenType(.rowTitle)
                    .foregroundStyle(palette.foreground)
                    .lineLimit(1)
                    .truncationMode(.middle)
                HStack(spacing: AidenSpacing.xs) {
                    Text(file.change.title)
                    let folder = (file.path as NSString).deletingLastPathComponent
                    if !folder.isEmpty { Text(verbatim: "· \(folder)").lineLimit(1).truncationMode(.head) }
                }
                .aidenType(.footnote)
                .foregroundStyle(palette.secondary)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            AidenLineCounts(additions: file.additions, deletions: file.deletions)
                .aidenType(.footnote)
        }
        .padding(.vertical, AidenSettingsTokens.rowVPadding)
        .padding(.trailing, AidenSettingsTokens.rowHPadding)
        .accessibilityElement(children: .combine)
    }
}

#Preview("Git review") {
    @Previewable @State var included: Set<String> = ["Sources/App.swift", "README.md"]
    @Previewable @State var message = ""
    NavigationStack {
        AidenGitReviewScreen(
            branch: "feature/upload-retry",
            files: [
                AidenGitReviewFile(path: "Sources/App.swift", change: .modified, additions: 18, deletions: 4),
                AidenGitReviewFile(path: "README.md", change: .modified, additions: 3, deletions: 1),
                AidenGitReviewFile(path: "Sources/Upload/Retry.swift", change: .added, additions: 64, deletions: 0),
            ],
            included: $included,
            message: $message,
            onOpenFile: { _ in },
            onCommit: {}
        )
    }
}
