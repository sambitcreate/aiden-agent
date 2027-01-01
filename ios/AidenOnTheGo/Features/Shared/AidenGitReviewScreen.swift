import SwiftUI

/// A changed file on the Git review page.
struct AidenGitReviewFile: Identifiable, Equatable, Sendable {
    enum Change: Sendable {
        case added, modified, deleted, renamed, untracked, conflicted

        var title: LocalizedStringKey {
            switch self {
            case .added: "Added"
            case .modified: "Modified"
            case .deleted: "Deleted"
            case .renamed: "Renamed"
            case .untracked: "New"
            case .conflicted: "Conflict"
            }
        }

        /// The semantic tone of the change's label. Only a file that needs
        /// attention or adds or removes a whole file is coloured; an edit
        /// stays quiet so the list doesn't shout.
        var tone: AidenStatusTone {
            switch self {
            case .added, .untracked: .success
            case .deleted: .danger
            case .conflicted: .warning
            case .modified, .renamed: .neutral
            }
        }
    }

    /// The computer's opaque id for the file, or the path when there is none.
    let id: String
    let path: String
    let change: Change
    /// Nil when the computer didn't count the file's lines (a binary file).
    let additions: Int?
    let deletions: Int?

    init(id: String? = nil, path: String, change: Change, additions: Int?, deletions: Int?) {
        self.id = id ?? path
        self.path = path
        self.change = change
        self.additions = additions
        self.deletions = deletions
    }
}

/// The Git review page: the branch as its title with the commit's line totals
/// under it, the changed files each marked when the commit includes it, a
/// filled message field, and Commit pinned at the bottom. Loading and
/// committing belong to the caller; this lays the page out and reports what
/// the person chose.
struct AidenGitReviewScreen: View {
    let branch: String
    let files: [AidenGitReviewFile]
    let included: Set<String>
    @Binding var message: String
    var isLoading = false
    var isCommitting = false
    /// False while the computer says this snapshot can't be committed.
    var canCommitSnapshot = true
    /// Changes the computer counted but didn't share, shown in place of
    /// "Nothing to commit" so a hidden change never reads as a clean tree.
    var hiddenChanges: Int?
    /// Why the review couldn't be read, shown in place of the files so an
    /// unknown tree never reads as a clean one.
    var unavailableReason: String?
    var onRetry: (() -> Void)?
    /// A line under the files: why some aren't included, or why Commit waits.
    var notice: String?
    /// With a toggle each file's mark is a checkbox; without one the marks
    /// only show what the commit takes.
    var onToggleFile: ((AidenGitReviewFile) -> Void)?
    var onOpenFile: ((AidenGitReviewFile) -> Void)?
    /// True once the page should put the caret in the message field, as when
    /// a run's Commit opened it and the review can be committed.
    var focusesMessage = false
    let onCommit: () -> Void

    @Environment(\.aidenPalette) private var palette
    @FocusState private var isMessageFocused: Bool

    init(
        branch: String,
        files: [AidenGitReviewFile],
        included: Set<String>,
        message: Binding<String>,
        isLoading: Bool = false,
        isCommitting: Bool = false,
        canCommitSnapshot: Bool = true,
        hiddenChanges: Int? = nil,
        unavailableReason: String? = nil,
        onRetry: (() -> Void)? = nil,
        notice: String? = nil,
        onToggleFile: ((AidenGitReviewFile) -> Void)? = nil,
        onOpenFile: ((AidenGitReviewFile) -> Void)? = nil,
        focusesMessage: Bool = false,
        onCommit: @escaping () -> Void
    ) {
        self.branch = branch
        self.files = files
        self.included = included
        _message = message
        self.isLoading = isLoading
        self.isCommitting = isCommitting
        self.canCommitSnapshot = canCommitSnapshot
        self.hiddenChanges = hiddenChanges
        self.unavailableReason = unavailableReason
        self.onRetry = onRetry
        self.notice = notice
        self.onToggleFile = onToggleFile
        self.onOpenFile = onOpenFile
        self.focusesMessage = focusesMessage
        self.onCommit = onCommit
    }

    /// Commit needs a message and at least one included file.
    static func canCommit(message: String, included: Set<String>, files: [AidenGitReviewFile]) -> Bool {
        !message.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            && files.contains { included.contains($0.id) }
    }

    /// The included files' line totals, or nil when none of them was counted,
    /// so an unknown size never reads as "+0 −0".
    static func totals(of files: [AidenGitReviewFile]) -> (additions: Int, deletions: Int)? {
        let counted = files.filter { $0.additions != nil || $0.deletions != nil }
        guard !counted.isEmpty else { return nil }
        return (
            counted.reduce(0) { $0 + ($1.additions ?? 0) },
            counted.reduce(0) { $0 + ($1.deletions ?? 0) }
        )
    }

    var body: some View {
        let chosen = files.filter { included.contains($0.id) }
        AidenLargeTitlePage("\(branch)") {
            VStack(alignment: .leading, spacing: AidenSpacing.m) {
                if let totals = Self.totals(of: chosen) {
                    AidenLineCounts(additions: totals.additions, deletions: totals.deletions)
                        .aidenType(.rowValue)
                        .contentTransition(.numericText())
                        .padding(.horizontal, AidenSettingsTokens.captionHPadding)
                }
                filesCard
                if let notice {
                    Text(notice)
                        .aidenType(.footnote)
                        .foregroundStyle(palette.secondary)
                        .padding(.horizontal, AidenSettingsTokens.captionHPadding)
                }
            }
            messageField
        }
        .aidenBottomActionBar {
            Button(action: onCommit) {
                ZStack {
                    Text("Commit").opacity(isCommitting ? 0 : 1)
                    if isCommitting { ProgressView().controlSize(.small) }
                }
                .frame(maxWidth: .infinity)
            }
            .buttonStyle(AidenCapsuleButtonStyle(kind: .primary, fullWidth: true))
            .disabled(isCommitting || !canCommitSnapshot || !Self.canCommit(message: message, included: included, files: files))
            .accessibilityLabel(chosen.count == 1 ? Text("Commit 1 file") : Text("Commit \(chosen.count) files"))
            .accessibilityIdentifier("git-commit")
        }
    }

    private var filesCard: some View {
        AidenGroupedCard {
            if isLoading && files.isEmpty {
                AidenSkeletonRow(showsIcon: false, titleWidth: 0.5)
                    .padding(.vertical, AidenSpacing.m)
                    .accessibilityElement(children: .ignore)
                    .accessibilityLabel("Loading changes")
                AidenSkeletonRow(showsIcon: false, titleWidth: 0.62)
                    .padding(.vertical, AidenSpacing.m)
                    .accessibilityHidden(true)
                AidenSkeletonRow(showsIcon: false, titleWidth: 0.42)
                    .padding(.vertical, AidenSpacing.m)
                    .accessibilityHidden(true)
            } else if files.isEmpty, let unavailableReason {
                AidenSettingsRow(
                    icon: "exclamationmark.triangle",
                    title: "Changes unavailable",
                    subtitle: "\(unavailableReason)",
                    accessory: onRetry == nil ? .none : .value("Try Again"),
                    action: onRetry
                )
                .accessibilityIdentifier("git-review-unavailable")
            } else if files.isEmpty, let hiddenChanges {
                AidenSettingsRow(
                    icon: "eye.slash",
                    title: "^[\(hiddenChanges) change](inflect: true) hidden",
                    subtitle: "The computer didn't share these files with this phone."
                )
            } else if files.isEmpty {
                AidenSettingsRow(icon: "checkmark.circle", title: "Nothing to commit", subtitle: "The working tree is clean.")
            } else {
                ForEach(files) { file in
                    AidenGitFileRow(
                        file: file,
                        isIncluded: included.contains(file.id),
                        onToggle: onToggleFile.map { toggle in { toggle(file) } },
                        onOpen: onOpenFile.map { open in { open(file) } }
                    )
                }
            }
        }
    }

    /// Filled like the cards around it; focus shows in the caret alone.
    private var messageField: some View {
        TextField(
            "Commit message",
            text: $message,
            prompt: Text("Commit message").foregroundStyle(palette.secondary),
            axis: .vertical
        )
            .aidenType(.rowValue)
            .lineLimit(1...6)
            .foregroundStyle(palette.foreground)
            .padding(.horizontal, AidenSettingsTokens.rowHPadding)
            .padding(.vertical, AidenSpacing.m)
            .frame(minHeight: AidenSettingsTokens.rowMinHeight)
            .background(
                AidenSettingsTokens.cardFill(palette),
                in: RoundedRectangle(cornerRadius: AidenSettingsTokens.cardRadius, style: .continuous)
            )
            .accessibilityLabel("Commit message")
            .accessibilityIdentifier("git-commit-message")
            .focused($isMessageFocused)
            .onChange(of: focusesMessage, initial: true) { _, focuses in
                if focuses { isMessageFocused = true }
            }
    }
}

/// A changed file: a mark that shows whether the commit includes it, its name
/// and folder, and its line counts. With `onToggle` the mark is a checkbox;
/// with `onOpen` the name opens the diff. The two are separate buttons.
/// A file the commit leaves out is dimmed.
struct AidenGitFileRow: View {
    let file: AidenGitReviewFile
    let isIncluded: Bool
    var onToggle: (() -> Void)?
    var onOpen: (() -> Void)?

    @Environment(\.aidenPalette) private var palette
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    var body: some View {
        HStack(spacing: 0) {
            mark
            if let onOpen {
                Button(action: onOpen) { details.contentShape(Rectangle()) }
                    .buttonStyle(AidenSettingsRowButtonStyle())
                    .accessibilityHint("Shows the diff")
            } else {
                details
            }
        }
        .frame(minHeight: AidenSettingsTokens.rowMinHeight)
        .aidenSeparatorInset(AidenSettingsTokens.rowHPadding - AidenSpacing.m + AidenSettingsTokens.minimumHitSize)
    }

    /// A checkbox only when it toggles; otherwise a plain check or dash, so a
    /// mark the person can't change never looks like a control.
    @ViewBuilder
    private var mark: some View {
        let name = onToggle == nil
            ? (isIncluded ? "checkmark" : "minus")
            : (isIncluded ? "checkmark.square.fill" : "square")
        let symbol = Image(systemName: name)
            .aidenType(.rowTitle)
            .foregroundStyle(isIncluded ? palette.foreground : palette.secondary)
            .frame(minWidth: AidenSettingsTokens.minimumHitSize, minHeight: AidenSettingsTokens.minimumHitSize)
            .contentShape(Rectangle())
        Group {
            if let onToggle {
                Button(action: onToggle) { symbol }
                    .buttonStyle(.plain)
                    .accessibilityLabel(Text("Include \(file.path)"))
                    .accessibilityAddTraits(isIncluded ? .isSelected : [])
            } else {
                symbol.accessibilityHidden(true)
            }
        }
        .padding(.leading, AidenSettingsTokens.rowHPadding - AidenSpacing.m)
    }

    private var details: some View {
        // Accessibility sizes: the name takes the line, its counts go under it.
        let layout = dynamicTypeSize.isAccessibilitySize
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: AidenSpacing.xs))
            : AnyLayout(HStackLayout(spacing: AidenSpacing.s))
        return layout {
            VStack(alignment: .leading, spacing: 0) {
                Text(verbatim: (file.path as NSString).lastPathComponent)
                    .aidenType(.rowTitle)
                    .foregroundStyle(palette.foreground)
                    .lineLimit(1)
                    .truncationMode(.middle)
                HStack(spacing: AidenSpacing.xs) {
                    Text(file.change.title)
                        .foregroundStyle(file.change.tone == .neutral
                            ? palette.secondary
                            : Color(aidenHex: file.change.tone.textHex(palette)))
                        .fixedSize()
                    let folder = (file.path as NSString).deletingLastPathComponent
                    if !folder.isEmpty {
                        Text(verbatim: "· \(folder)")
                            .foregroundStyle(palette.secondary)
                            .lineLimit(1)
                            .truncationMode(.head)
                    }
                }
                .aidenType(.footnote)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            if file.additions != nil || file.deletions != nil {
                AidenLineCounts(additions: file.additions ?? 0, deletions: file.deletions ?? 0)
                    .aidenType(.footnote)
            }
        }
        .padding(.vertical, AidenSettingsTokens.rowVPadding)
        .padding(.trailing, AidenSettingsTokens.rowHPadding)
        .opacity(isIncluded ? 1 : 0.55)
        .accessibilityElement(children: .combine)
        .accessibilityValue(onToggle == nil ? (isIncluded ? Text("Included") : Text("Not included")) : Text(""))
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
            included: included,
            message: $message,
            onToggleFile: { file in
                if included.contains(file.id) { included.remove(file.id) } else { included.insert(file.id) }
            },
            onOpenFile: { _ in },
            onCommit: {}
        )
    }
}
