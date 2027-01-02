import SwiftUI

/// A settled run's work as one quiet line: "Worked for 2m 14s, 7 steps".
/// A tap opens the steps beneath it. The choice lives in the transcript's
/// shared expansion state, so it survives rows being rebuilt.
struct AidenRunFoldView<Content: View>: View {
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
        VStack(alignment: .leading, spacing: AidenSpacing.m) {
            AidenQuietLine(
                fold.headline,
                detail: fold.failureCount > 0 ? String(localized: "\(fold.failureCount) failed") : nil,
                detailTone: .danger,
                isExpanded: isExpanded
            ) {
                withAidenMotion(.choose, reduceMotion: reduceMotion) {
                    expansion.toggle(id: fold.id, byDefault: false)
                    toggles += 1
                }
            }
            .accessibilityIdentifier("aiden.run.fold")
            .accessibilityLabel(fold.accessibilityLabel(isExpanded: isExpanded))
            .accessibilityValue("")
            .accessibilityHint(isExpanded ? String(localized: "Hides the steps") : String(localized: "Shows the steps"))

            if isExpanded {
                VStack(alignment: .leading, spacing: AidenSpacing.m) { content() }
                    .transition(.opacity)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// What a run-changes row under a reply opens (`AidenRunChangesCard`): the
/// workspace's Git review sheet.
struct AidenRunChangesActions {
    let onReview: () -> Void
}

/// The running chat's status line above the composer: the task it is on, how
/// far through the list it is, and Details, which opens the task sheet.
struct AidenRunStatusLineView: View {
    @Environment(\.aidenPalette) private var palette
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    let text: String
    let isStale: Bool
    let openDetails: () -> Void

    var body: some View {
        Group {
            if dynamicTypeSize.isAccessibilitySize {
                VStack(alignment: .leading, spacing: AidenSpacing.xs) {
                    Text(text)
                        .aidenType(.control)
                        .monospacedDigit()
                        .foregroundStyle(isStale ? palette.secondary.opacity(0.7) : palette.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                        .aidenValueTransition()
                        .aidenAnimation(.choose, value: text)
                    detailsButton
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            } else {
                HStack(spacing: AidenSpacing.s) {
                    Text(text)
                        .aidenType(.control)
                        .monospacedDigit()
                        .foregroundStyle(isStale ? palette.secondary.opacity(0.7) : palette.secondary)
                        .lineLimit(1)
                        .truncationMode(.tail)
                        .aidenValueTransition()
                        .aidenAnimation(.choose, value: text)
                    Spacer(minLength: AidenSpacing.xs)
                    detailsButton
                }
            }
        }
        .padding(.horizontal, AidenSpacing.xs)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("aiden.run.statusLine")
    }

    private var detailsButton: some View {
        Button("Details", action: openDetails)
            .aidenType(.control)
            .fontWeight(.medium)
            .foregroundStyle(palette.secondary)
            .frame(minHeight: AidenSettingsTokens.minimumHitSize)
            .contentShape(Rectangle())
            .buttonStyle(.plain)
            .accessibilityHint("Opens task progress")
    }
}
