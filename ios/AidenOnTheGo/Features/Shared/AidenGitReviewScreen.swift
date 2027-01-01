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

        func title(in folder: String) -> LocalizedStringKey {
            switch self {
            case .added: "Added in \(folder)"
            case .modified: "Modified in \(folder)"
            case .deleted: "Deleted from \(folder)"
            case .renamed: "Renamed in \(folder)"
            case .untracked: "New in \(folder)"
            case .conflicted: "Conflict in \(folder)"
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

/// The Git review page: the branch, the files a commit takes, what can follow
/// a commit, and the message over Commit at the foot. Loading and committing
/// belong to the caller; this lays the page out and reports what the person
/// chose.
struct AidenGitReviewScreen: View {
    /// What the page opens besides a file. A nil one has no row.
    struct Actions {
        var openBranches: (() -> Void)?
        var push: (() -> Void)?
        var compare: (() -> Void)?
        /// The computer is being asked whether a push is allowed.
        var isPreparingPush = false
        /// False while the computer is out of reach or making a change.
        var isEnabled = true
    }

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
    var onRetry: () async -> Void = {}
    /// A line under the files: why some aren't included, or why Commit waits.
    var notice: String?
    var actions = Actions()
    /// The file whose diff is on its way.
    var openingFile: String?
    var onOpenFile: ((AidenGitReviewFile) -> Void)?
    /// True once the page should put the caret in the message field, as when
    /// a run's Commit opened it and the review can be committed.
    var focusesMessage = false
    let onCommit: () -> Void

    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @FocusState private var isMessageFocused: Bool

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

    private var chosen: [AidenGitReviewFile] { files.filter { included.contains($0.id) } }

    /// A tree with nothing to commit has no use for a message or a button.
    private var showsCommit: Bool { isLoading || isCommitting || !files.isEmpty }

    var body: some View {
        AidenLargeTitlePage("Git") {
            AidenGroupedCard {
                AidenSettingsRow(
                    title: "Branch",
                    accessory: actions.openBranches == nil ? .value("\(branch)") : .valueChevron("\(branch)"),
                    action: actions.openBranches
                )
                .accessibilityIdentifier("git-branch")
            }
            VStack(alignment: .leading, spacing: AidenSpacing.s) {
                changes
                if let notice {
                    Text(verbatim: notice)
                        .aidenType(.footnote)
                        .foregroundStyle(palette.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                        .padding(.horizontal, AidenSettingsTokens.captionHPadding)
                        .id(notice)
                        .transition(.aidenArrive(reduceMotion: reduceMotion))
                }
            }
            if actions.push != nil || actions.compare != nil { afterCommitting }
        }
        .aidenAnimation(.change, value: files)
        .aidenAnimation(.change, value: notice)
        .aidenAnimation(.fade, value: isLoading)
        .aidenAnimation(.fade, value: unavailableReason)
        .scrollDismissesKeyboard(.interactively)
        .aidenBottomActionBar {
            if showsCommit {
                VStack(spacing: AidenSpacing.s) {
                    messageField
                    commitButton
                }
                .transition(.opacity)
            }
        }
        .aidenAnimation(.change, value: showsCommit)
    }

    private var commitTitle: LocalizedStringKey {
        switch chosen.count {
        case 0: "Commit"
        case 1: "Commit 1 file"
        default: "Commit \(chosen.count) files"
        }
    }

    private var commitButton: some View {
        AidenBusyButton(commitTitle, isBusy: isCommitting) {
            isMessageFocused = false
            onCommit()
        }
        .aidenValueTransition(Double(chosen.count))
        .aidenAnimation(.change, value: chosen.count)
        .disabled(isCommitting || !canCommitSnapshot || !Self.canCommit(message: message, included: included, files: files))
        .accessibilityIdentifier("git-commit")
    }

    @ViewBuilder private var changes: some View {
        if files.isEmpty, let unavailableReason {
            AidenLoadFailureLine("Changes unavailable", reason: unavailableReason, retry: onRetry)
                .accessibilityElement(children: .contain)
                .accessibilityIdentifier("git-review-unavailable")
        } else if files.isEmpty, !isLoading {
            words(
                hiddenChanges.map { "^[\($0) change](inflect: true) hidden" } ?? "Nothing to commit",
                detail: hiddenChanges == nil
                    ? "The working tree is clean." : "The computer didn't share these files with this phone."
            )
        } else {
            AidenSettingsSection("In this commit") {
                if files.isEmpty {
                    ForEach(0..<3, id: \.self) { index in
                        AidenSkeletonRow(showsIcon: false, titleWidth: [0.5, 0.62, 0.42][index])
                            .accessibilityHidden(index > 0)
                    }
                }
                ForEach(files) { file in
                    AidenGitFileRow(
                        file: file,
                        isIncluded: included.contains(file.id),
                        isOpening: openingFile == file.id,
                        onOpen: onOpenFile.map { open in { open(file) } }
                    )
                }
            } trailing: {
                if let totals = Self.totals(of: chosen) {
                    AidenLineCounts(additions: totals.additions, deletions: totals.deletions, style: .quiet)
                        .aidenType(.footnote)
                }
            }
        }
    }

    private func words(_ title: LocalizedStringKey, detail: LocalizedStringKey) -> some View {
        VStack(alignment: .leading, spacing: AidenSpacing.xs) {
            Text(title)
                .aidenType(.rowTitle)
                .foregroundStyle(palette.foreground)
            Text(detail)
                .aidenType(.footnote)
                .foregroundStyle(palette.secondary)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, AidenSettingsTokens.captionHPadding)
        .accessibilityElement(children: .combine)
    }

    private var afterCommitting: some View {
        AidenSettingsSection("After committing") {
            if let push = actions.push {
                if actions.isPreparingPush {
                    AidenSettingsRow(title: "Push") { ProgressView().controlSize(.small) }
                        .accessibilityValue(Text("Checking"))
                } else {
                    AidenSettingsRow(title: "Push", accessory: .chevron, action: push)
                }
            }
            if let compare = actions.compare {
                AidenSettingsRow(title: "Compare", accessory: .chevron, action: compare)
            }
        }
        .disabled(!actions.isEnabled)
    }

    /// Filled like the cards over it; focus shows in the caret alone.
    private var messageField: some View {
        TextField(
            "Commit message",
            text: $message,
            prompt: Text("Commit message").foregroundStyle(palette.secondary),
            axis: .vertical
        )
            .aidenType(.rowTitle)
            // The field and the button share what the keyboard leaves.
            .lineLimit(1...(dynamicTypeSize.isAccessibilitySize ? 2 : 5))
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

/// A changed file: whether the commit takes it, its name over what happened to
/// it and where, and its line counts. A tap opens its diff.
struct AidenGitFileRow: View {
    let file: AidenGitReviewFile
    /// Nil where nothing is being committed, as in a comparison.
    var isIncluded: Bool?
    var isOpening = false
    var onOpen: (() -> Void)?
    @Environment(\.aidenPalette) private var palette
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    private var folder: String { (file.path as NSString).deletingLastPathComponent }

    var body: some View {
        Group {
            if let onOpen {
                Button(action: onOpen) { label.contentShape(Rectangle()) }
                    .buttonStyle(AidenSettingsRowButtonStyle())
                    .accessibilityHint("Shows the diff")
            } else {
                label
            }
        }
        .accessibilityValue(isIncluded.map { $0 ? Text("Included") : Text("Not included") } ?? Text(""))
        .aidenSeparatorInset(AidenSettingsTokens.rowHPadding + (isIncluded == nil ? 0 : markWidth + AidenSpacing.m))
    }

    private var markWidth: CGFloat { AidenSpacing.xl }

    private var label: some View {
        HStack(spacing: AidenSpacing.m) {
            // A plain check or dash, since the person can't change it here.
            if let isIncluded {
                Image(systemName: isIncluded ? "checkmark" : "minus")
                    .aidenType(.control)
                    .fontWeight(.semibold)
                    .foregroundStyle(isIncluded ? palette.foreground : palette.secondary)
                    .contentTransition(.symbolEffect(.replace))
                    .frame(minWidth: markWidth)
                    .accessibilityHidden(true)
            }
            details
            if isOpening {
                ProgressView().controlSize(.small)
            } else if onOpen != nil {
                Image(systemName: "chevron.right")
                    .aidenType(.footnote)
                    .fontWeight(.semibold)
                    .foregroundStyle(AidenSettingsTokens.chevron(palette))
                    .accessibilityHidden(true)
            }
        }
        .padding(.horizontal, AidenSettingsTokens.rowHPadding)
        .padding(.vertical, AidenSettingsTokens.rowVPadding)
        .frame(minHeight: AidenSettingsTokens.twoLineRowMinHeight)
        .aidenAnimation(.change, value: isIncluded)
    }

    private var details: some View {
        // Accessibility sizes: the name takes the line, its counts go under it.
        let layout = dynamicTypeSize.isAccessibilitySize
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: AidenSpacing.xs))
            : AnyLayout(HStackLayout(spacing: AidenSpacing.s))
        return layout {
            VStack(alignment: .leading, spacing: 2) {
                Text(verbatim: (file.path as NSString).lastPathComponent)
                    .aidenType(.rowTitle)
                    .foregroundStyle(isIncluded == false ? palette.secondary : palette.foreground)
                    .lineLimit(dynamicTypeSize.isAccessibilitySize ? 3 : 1)
                    .truncationMode(.middle)
                Text(folder.isEmpty ? file.change.title : file.change.title(in: folder))
                    .aidenType(.footnote)
                    .foregroundStyle(file.change == .conflicted ? palette.warningText : palette.secondary)
                    .lineLimit(dynamicTypeSize.isAccessibilitySize ? 3 : 1)
                    .truncationMode(.middle)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            if file.additions != nil || file.deletions != nil {
                AidenLineCounts(additions: file.additions ?? 0, deletions: file.deletions ?? 0, style: .quiet)
                    .aidenType(.footnote)
                    .fixedSize()
            }
        }
        .accessibilityElement(children: .combine)
    }
}

#Preview("Git review") {
    @Previewable @State var message = ""
    NavigationStack {
        AidenGitReviewScreen(
            branch: "feature/upload-retry",
            files: [
                AidenGitReviewFile(path: "Sources/App.swift", change: .modified, additions: 18, deletions: 4),
                AidenGitReviewFile(path: "README.md", change: .conflicted, additions: 3, deletions: 1),
                AidenGitReviewFile(path: "Sources/Upload/Retry.swift", change: .added, additions: 64, deletions: 0),
            ],
            included: ["Sources/App.swift", "Sources/Upload/Retry.swift"],
            message: $message,
            actions: .init(openBranches: {}, push: {}, compare: {}),
            onOpenFile: { _ in },
            onCommit: {}
        )
    }
}
