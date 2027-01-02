import SwiftUI

/// One line of a unified diff, sorted by what it does to the file.
struct AidenGitDiffLine: Equatable, Sendable {
    enum Kind: Equatable, Sendable {
        /// A file header ("diff --git", "+++ b/…", "index …").
        case header
        /// A hunk header ("@@ -1,4 +1,6 @@").
        case hunk
        case added
        case removed
        case context
    }

    let kind: Kind
    /// The line as the computer sent it, marker included.
    let raw: String

    /// The line without its leading "+", "-" or " ", for showing changes by
    /// colour alone. Headers keep every character.
    var body: String {
        switch kind {
        case .added, .removed, .context:
            ["+", "-", " "].contains(where: raw.hasPrefix) ? String(raw.dropFirst()) : raw
        case .header, .hunk:
            raw
        }
    }

    static func parse(_ diff: String) -> [AidenGitDiffLine] {
        var lines = diff.split(separator: "\n", omittingEmptySubsequences: false).map(String.init)
        if lines.last == "" { lines.removeLast() }
        var hunk: HunkBudget?
        return lines.map { line in
            let kind = classify(line, inHunk: hunk != nil)
            switch kind {
            case .hunk: hunk = HunkBudget(header: line)
            case .header: hunk = nil
            default:
                // A hunk ends once its declared lines are used up, so the
                // next file's "---" and "+++" read as headers even without a
                // "diff --git" line between files.
                hunk?.consume(kind, isMarker: line.hasPrefix("\\"))
                if hunk?.isSpent == true { hunk = nil }
            }
            return AidenGitDiffLine(kind: kind, raw: line)
        }
    }

    /// The old and new line counts a hunk header declares. A header without
    /// readable counts never runs out, so its hunk lasts to the next header.
    private struct HunkBudget {
        var old: Int?
        var new: Int?

        init(header: String) {
            // "@@ -a[,b] +c[,d] @@": a missing count means one line.
            let fields = header.split(separator: " ")
            func count(_ prefix: Character) -> Int? {
                guard let field = fields.first(where: { $0.first == prefix && $0.count > 1 }) else { return nil }
                let parts = field.dropFirst().split(separator: ",", omittingEmptySubsequences: false)
                guard parts.count <= 2, Int(parts[0]) != nil else { return nil }
                return parts.count == 2 ? Int(parts[1]) : 1
            }
            old = count("-")
            new = count("+")
            if old == nil || new == nil {
                old = nil
                new = nil
            }
        }

        mutating func consume(_ kind: Kind, isMarker: Bool) {
            guard !isMarker, let oldCount = old, let newCount = new else { return }
            switch kind {
            case .removed: old = oldCount - 1
            case .added: new = newCount - 1
            case .context:
                old = oldCount - 1
                new = newCount - 1
            case .header, .hunk: break
            }
        }

        var isSpent: Bool {
            guard let old, let new else { return false }
            return old <= 0 && new <= 0
        }
    }

    private static let headerPrefixes = [
        "--- ", "+++ ", "index ", "new file mode", "deleted file mode", "old mode", "new mode",
        "similarity index", "dissimilarity index", "rename from", "rename to", "copy from", "copy to", "Binary files",
    ]

    /// "+++" and "---" before a hunk name the files rather than add or remove
    /// a line; inside a hunk they are ordinary changed lines.
    private static func classify(_ line: String, inHunk: Bool) -> Kind {
        if line.hasPrefix("@@") { return .hunk }
        if line.hasPrefix("diff --git ") { return .header }
        if !inHunk, headerPrefixes.contains(where: line.hasPrefix) { return .header }
        if line.hasPrefix("+") { return .added }
        if line.hasPrefix("-") { return .removed }
        return .context
    }
}

/// A file's diff in monospaced type, long lines wrapping to the screen: added and removed lines in soft success
/// and danger fills, hunk headers in a soft accent. Appearance's diff marker
/// setting decides whether the "+" and "−" stay at the start of each line;
/// VoiceOver always names the change.
struct AidenGitDiffText: View {
    let diff: AidenGitDiff

    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenDiffMarkers) private var markers

    var body: some View {
        let lines = AidenGitDiffLine.parse(diff.diff)
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 0) {
                if lines.isEmpty {
                    Text("No text changes to show.")
                        .aidenType(.footnote)
                        .foregroundStyle(palette.secondary)
                        .padding(AidenSpacing.l)
                }
                ForEach(Array(lines.enumerated()), id: \.offset) { _, line in
                    row(line)
                }
                if diff.truncated {
                    Text("The rest of this diff is too long to show on the phone.")
                        .aidenType(.footnote)
                        .foregroundStyle(palette.secondary)
                        .padding(AidenSpacing.l)
                }
            }
            .padding(.vertical, AidenSpacing.s)
            .textSelection(.enabled)
        }
        .background(AidenSettingsTokens.pageBackground(palette))
    }

    private func row(_ line: AidenGitDiffLine) -> some View {
        let text = markers == .symbols ? line.raw : line.body
        return Text(verbatim: text.isEmpty ? " " : text)
            .font(.system(.footnote, design: .monospaced))
            .foregroundStyle(foreground(line.kind))
            .padding(.horizontal, AidenSpacing.l)
            .padding(.vertical, 1)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(fill(line.kind))
            .accessibilityLabel(accessibilityText(line))
    }

    private func foreground(_ kind: AidenGitDiffLine.Kind) -> Color {
        switch kind {
        case .header, .hunk: palette.secondary
        case .added, .removed, .context: palette.foreground
        }
    }

    private func fill(_ kind: AidenGitDiffLine.Kind) -> Color {
        switch kind {
        case .added: palette.success.opacity(0.16)
        case .removed: palette.danger.opacity(0.14)
        case .hunk: palette.accent.opacity(0.10)
        case .header, .context: .clear
        }
    }

    private func accessibilityText(_ line: AidenGitDiffLine) -> String {
        switch line.kind {
        case .added: String(localized: "Added: \(line.body)")
        case .removed: String(localized: "Removed: \(line.body)")
        case .context, .header, .hunk: line.body
        }
    }
}
