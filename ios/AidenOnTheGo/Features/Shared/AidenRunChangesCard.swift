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

/// The sums a run-changes row shows.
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

/// One calm row under the latest run that changed files: "2 files changed",
/// line counts in text-safe colours, and a chevron opening Git review.
struct AidenRunChangesCard: View {
    let files: [AidenRunChangedFile]
    let onReview: () -> Void

    @Environment(\.aidenPalette) private var palette
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    init(
        files: [AidenRunChangedFile],
        onReview: @escaping () -> Void
    ) {
        self.files = files
        self.onReview = onReview
    }

    var body: some View {
        let summary = AidenRunChangesSummary(files)
        let title = summary.fileCount == 1 ? "1 file changed" : "\(summary.fileCount) files changed"
        Button(action: onReview) {
            HStack(spacing: AidenSpacing.s) {
                if dynamicTypeSize.isAccessibilitySize {
                    VStack(alignment: .leading, spacing: AidenSpacing.xs) {
                        Text(title)
                            .aidenType(.rowTitle)
                            .fontWeight(.semibold)
                            .foregroundStyle(palette.foreground)
                            .fixedSize(horizontal: false, vertical: true)
                        AidenLineCounts(additions: summary.additions, deletions: summary.deletions)
                            .aidenType(.footnote)
                    }
                    Spacer(minLength: AidenSpacing.s)
                } else {
                    Text(title)
                        .aidenType(.rowTitle)
                        .fontWeight(.semibold)
                        .foregroundStyle(palette.foreground)
                        .lineLimit(1)
                    Spacer(minLength: AidenSpacing.s)
                    AidenLineCounts(additions: summary.additions, deletions: summary.deletions)
                        .aidenType(.footnote)
                }
                Image(systemName: "chevron.right")
                    .aidenType(.footnote)
                    .fontWeight(.semibold)
                    .foregroundStyle(AidenSettingsTokens.chevron(palette))
                    .accessibilityHidden(true)
            }
            .padding(.horizontal, AidenSpacing.l)
            .padding(.vertical, AidenSpacing.m)
            .frame(maxWidth: .infinity, minHeight: AidenSettingsTokens.rowMinHeight, alignment: .leading)
            .background(
                AidenSettingsTokens.cardFill(palette),
                in: RoundedRectangle(cornerRadius: AidenRadius.card, style: .continuous)
            )
            .contentShape(RoundedRectangle(cornerRadius: AidenRadius.card, style: .continuous))
        }
        .buttonStyle(AidenPressStyle(scale: 0.99))
        .accessibilityElement(children: .combine)
        .accessibilityHint("Reviews the changes")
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
        ],
        onReview: {}
    )
    .padding()
}
