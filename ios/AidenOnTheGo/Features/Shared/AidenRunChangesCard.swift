import SwiftUI

/// One file a run changed, with its line counts.
struct AidenRunChangedFile: Identifiable, Equatable, Sendable {
    var id: String { path }
    let path: String
    let additions: Int
    let deletions: Int

    /// The last path component, which the row leads with.
    var name: String { (path as NSString).lastPathComponent }
    /// The folder the file sits in, or nil at the workspace root.
    var folder: String? {
        let folder = (path as NSString).deletingLastPathComponent
        return folder.isEmpty ? nil : folder
    }
}

/// The sums a run-changes card shows in its header.
struct AidenRunChangesSummary: Equatable, Sendable {
    let fileCount: Int
    let additions: Int
    let deletions: Int

    init(_ files: [AidenRunChangedFile]) {
        // A path the run touched twice counts once.
        var seen = Set<String>()
        var additions = 0
        var deletions = 0
        for file in files where seen.insert(file.path).inserted {
            additions += max(file.additions, 0)
            deletions += max(file.deletions, 0)
        }
        fileCount = seen.count
        self.additions = additions
        self.deletions = deletions
    }
}

/// The card at the end of a run that changed files: "3 files changed +42
/// −7", the first few files with their counts, and Review and Commit.
/// The card sits on the raised card fill; Commit is the one solid button and
/// Review is soft beside it, as in the design.
struct AidenRunChangesCard: View {
    let files: [AidenRunChangedFile]
    var visibleLimit = 3
    var isCommitting = false
    var onOpenFile: ((AidenRunChangedFile) -> Void)?
    let onReview: () -> Void
    var onCommit: (() -> Void)?

    @Environment(\.aidenPalette) private var palette

    init(
        files: [AidenRunChangedFile],
        visibleLimit: Int = 3,
        isCommitting: Bool = false,
        onOpenFile: ((AidenRunChangedFile) -> Void)? = nil,
        onReview: @escaping () -> Void,
        onCommit: (() -> Void)? = nil
    ) {
        self.files = files
        self.visibleLimit = visibleLimit
        self.isCommitting = isCommitting
        self.onOpenFile = onOpenFile
        self.onReview = onReview
        self.onCommit = onCommit
    }

    var body: some View {
        let summary = AidenRunChangesSummary(files)
        let shown = Array(files.prefix(max(visibleLimit, 0)))
        VStack(alignment: .leading, spacing: AidenSpacing.m) {
            HStack(alignment: .firstTextBaseline, spacing: AidenSpacing.s) {
                Image(systemName: "doc.on.doc")
                    .foregroundStyle(palette.secondary)
                    .accessibilityHidden(true)
                Text(summary.fileCount == 1 ? "1 file changed" : "\(summary.fileCount) files changed")
                    .fontWeight(.semibold)
                    .foregroundStyle(palette.foreground)
                    .frame(maxWidth: .infinity, alignment: .leading)
                AidenLineCounts(additions: summary.additions, deletions: summary.deletions)
            }
            .aidenType(.rowTitle)
            .accessibilityElement(children: .combine)

            VStack(spacing: 0) {
                ForEach(shown) { file in fileRow(file) }
                if files.count > shown.count {
                    Text("and \(files.count - shown.count) more")
                        .aidenType(.footnote)
                        .foregroundStyle(palette.secondary)
                        .frame(maxWidth: .infinity, minHeight: 32, alignment: .leading)
                }
            }

            ViewThatFits(in: .horizontal) {
                HStack(spacing: AidenSpacing.s) { buttons }
                VStack(spacing: AidenSpacing.s) { buttons }
            }
        }
        .padding(AidenSpacing.l)
        .background(AidenSettingsTokens.cardFill(palette), in: RoundedRectangle(cornerRadius: AidenRadius.card, style: .continuous))
        .accessibilityElement(children: .contain)
    }

    @ViewBuilder private func fileRow(_ file: AidenRunChangedFile) -> some View {
        let row = HStack(spacing: AidenSpacing.s) {
            VStack(alignment: .leading, spacing: 0) {
                Text(verbatim: file.name)
                    .aidenType(.rowValue)
                    .foregroundStyle(palette.foreground)
                    .lineLimit(1)
                    .truncationMode(.middle)
                if let folder = file.folder {
                    Text(verbatim: folder)
                        .aidenType(.footnote)
                        .foregroundStyle(palette.secondary)
                        .lineLimit(1)
                        .truncationMode(.head)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            AidenLineCounts(additions: file.additions, deletions: file.deletions)
                .aidenType(.footnote)
        }
        .frame(minHeight: AidenSettingsTokens.minimumHitSize)
        .contentShape(Rectangle())
        if let onOpenFile {
            Button { onOpenFile(file) } label: { row }
                .buttonStyle(.plain)
                .accessibilityElement(children: .combine)
        } else {
            row.accessibilityElement(children: .combine)
        }
    }

    @ViewBuilder private var buttons: some View {
        Button("Review", action: onReview)
            .buttonStyle(AidenCapsuleButtonStyle(kind: .soft, fullWidth: true))
        if let onCommit {
            Button(action: onCommit) {
                ZStack {
                    Text("Commit").opacity(isCommitting ? 0 : 1)
                    if isCommitting { ProgressView().controlSize(.small) }
                }
            }
            .buttonStyle(AidenCapsuleButtonStyle(kind: .primary, fullWidth: true))
            .disabled(isCommitting)
            .accessibilityValue(isCommitting ? Text("Committing") : Text(""))
        }
    }
}

/// "+42 −7", for VoiceOver in words. Quiet, it's a value like any other in a
/// row; tinted, the counts take the text-safe success and danger colours.
struct AidenLineCounts: View {
    enum Style { case tinted, quiet }

    let additions: Int
    let deletions: Int
    var style: Style = .tinted
    @Environment(\.aidenPalette) private var palette

    var body: some View {
        HStack(spacing: AidenSpacing.xs) {
            Text(verbatim: "+\(additions)")
                .foregroundStyle(style == .tinted ? palette.successText : palette.secondary)
            Text(verbatim: "\u{2212}\(deletions)")
                .foregroundStyle(style == .tinted ? palette.dangerText : palette.secondary)
        }
        .monospacedDigit()
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Text("\(additions) lines added, \(deletions) removed"))
    }
}

#Preview("Run changes") {
    AidenRunChangesCard(
        files: [
            AidenRunChangedFile(path: "ios/AidenOnTheGo/Features/Shared/AidenRunChangesCard.swift", additions: 120, deletions: 0),
            AidenRunChangedFile(path: "README.md", additions: 4, deletions: 2),
            AidenRunChangedFile(path: "docs/plans/ios.md", additions: 12, deletions: 5),
            AidenRunChangedFile(path: "package.json", additions: 1, deletions: 1),
        ],
        onOpenFile: { _ in },
        onReview: {},
        onCommit: {}
    )
    .padding()
}
