import SwiftUI

/// A settled run's work as one line: "Worked 2m 14s · Explored 3 files, …".
/// A tap opens the steps beneath it. The choice lives in the transcript's
/// shared expansion state, so it survives rows being rebuilt.
struct AidenRunFoldView<Content: View>: View {
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.aidenToolGroupExpansion) private var sharedExpansion
    @State private var ownExpansion = AidenToolStepGroupExpansion()
    @State private var toggles = 0
    let fold: AidenRunFold
    @ViewBuilder let content: () -> Content

    private var expansion: AidenToolStepGroupExpansion { sharedExpansion ?? ownExpansion }

    var body: some View {
        let _ = toggles
        let isExpanded = expansion.isExpanded(id: fold.id, byDefault: false)
        VStack(alignment: .leading, spacing: 10) {
            header(isExpanded: isExpanded)
            if isExpanded {
                VStack(alignment: .leading, spacing: 10) { content() }
                    .padding(.leading, AidenSpacing.s)
                    .transition(.opacity)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func header(isExpanded: Bool) -> some View {
        Button {
            withAnimation(reduceMotion ? nil : .snappy(duration: 0.2)) {
                expansion.toggle(id: fold.id, byDefault: false)
                toggles += 1
            }
        } label: {
            HStack(spacing: AidenSpacing.xs) {
                Image(systemName: "checkmark.circle")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(palette.secondary)
                    .accessibilityHidden(true)
                Text(fold.headline)
                    .font(.caption.weight(.semibold))
                    .monospacedDigit()
                    .foregroundStyle(palette.secondary)
                    // One line, ending in "…" when it runs long; the label
                    // VoiceOver reads and the open fold carry the whole line.
                    .lineLimit(1)
                    .truncationMode(.tail)
                if fold.failureCount > 0 {
                    Text("\(fold.failureCount) failed")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(palette.dangerText)
                        .lineLimit(1)
                        .fixedSize()
                }
                Image(systemName: "chevron.right")
                    .font(.caption2.weight(.semibold))
                    .foregroundStyle(palette.secondary)
                    .rotationEffect(.degrees(isExpanded ? 90 : 0))
                    .accessibilityHidden(true)
                Spacer(minLength: 0)
            }
            .padding(.horizontal, AidenSpacing.s)
            .padding(.vertical, AidenSpacing.xs)
            .frame(minHeight: 44)
            .background(palette.foreground.opacity(0.06), in: Capsule())
            .contentShape(Capsule())
        }
        .buttonStyle(.plain)
        .accessibilityIdentifier("aiden.run.fold")
        .accessibilityLabel(fold.accessibilityLabel(isExpanded: isExpanded))
        .accessibilityHint(isExpanded ? String(localized: "Hides the steps") : String(localized: "Shows the steps"))
    }
}

/// What a run-changes card under a reply can open (`AidenRunChangesCard`).
/// Commit never commits by itself: it opens the Git view's commit sheet over
/// a fresh review of the working tree.
struct AidenRunChangesActions {
    let onReview: () -> Void
    /// Nil without `git:write`: the card then offers Review alone.
    let onCommit: (() -> Void)?
}

/// Which Git page a run's card opened.
enum AidenRunGitSheet: String, Identifiable {
    case review, commit
    var id: String { rawValue }
}

/// The running chat's status line above the composer: the task it is on, how
/// far through the list it is, and Details, which opens the task sheet.
struct AidenRunStatusLineView: View {
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    let text: String
    let isStale: Bool
    let openDetails: () -> Void

    var body: some View {
        HStack(spacing: AidenSpacing.xs) {
            AidenListRowMark(mark: .working)
                .accessibilityHidden(true)
            Text(text)
                .aidenType(.footnote)
                .monospacedDigit()
                .foregroundStyle(isStale ? palette.secondary.opacity(0.7) : palette.secondary)
                .lineLimit(1)
                .truncationMode(.tail)
                .contentTransition(reduceMotion ? .identity : .numericText())
                .animation(reduceMotion ? nil : .snappy(duration: 0.2), value: text)
            Spacer(minLength: AidenSpacing.xs)
            Button("Details", action: openDetails)
                .aidenType(.footnote)
                .fontWeight(.semibold)
                .foregroundStyle(Color(aidenHex: palette.accentTextHex))
                .frame(minHeight: 44)
                .contentShape(Rectangle())
                .buttonStyle(.plain)
                .accessibilityHint("Opens task progress")
        }
        .padding(.horizontal, 4)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("aiden.run.statusLine")
    }
}
