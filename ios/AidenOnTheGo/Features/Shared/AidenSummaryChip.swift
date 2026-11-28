import SwiftUI

/// A soft capsule that sums up part of a chat or a page and opens it: "3
/// files changed", "2 sources", "Used Calendar". Shown in a row of chips
/// that wraps to a column when the row doesn't fit (`AidenSummaryChipRow`).
struct AidenSummaryChip: View {
    let symbol: String
    let title: LocalizedStringKey
    var action: (() -> Void)?
    /// The chip is a Menu's label: it shows the up-down glyph of a choice
    /// and takes a 44pt hit area, as the button chip does.
    var showsChoices = false

    @Environment(\.aidenPalette) private var palette

    init(symbol: String, title: LocalizedStringKey, showsChoices: Bool = false, action: (() -> Void)? = nil) {
        self.symbol = symbol
        self.title = title
        self.showsChoices = showsChoices
        self.action = action
    }

    var body: some View {
        if let action {
            Button(action: action) { label(trailing: "chevron.right") }
                .buttonStyle(AidenSummaryChipButtonStyle())
        } else if showsChoices {
            label(trailing: "chevron.up.chevron.down")
                .background(palette.foreground.opacity(0.06), in: Capsule())
                .modifier(AidenSummaryChipHitArea())
        } else {
            label(trailing: nil)
                .background(palette.foreground.opacity(0.06), in: Capsule())
                .accessibilityElement(children: .combine)
        }
    }

    private func label(trailing: String?) -> some View {
        HStack(spacing: AidenSpacing.xs) {
            Image(systemName: symbol)
                .foregroundStyle(palette.secondary)
                .accessibilityHidden(true)
            Text(title)
                .foregroundStyle(palette.foreground)
                .lineLimit(1)
            if let trailing {
                Image(systemName: trailing)
                    .font(.caption2.weight(.semibold))
                    .foregroundStyle(palette.secondary)
                    .accessibilityHidden(true)
            }
        }
        .aidenType(.footnote)
        .padding(.horizontal, AidenSpacing.m)
        .padding(.vertical, AidenSpacing.s)
        .frame(minHeight: 36)
        .contentShape(Capsule())
    }
}

private struct AidenSummaryChipButtonStyle: ButtonStyle {
    @Environment(\.aidenPalette) private var palette

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .background(palette.foreground.opacity(configuration.isPressed ? 0.12 : 0.06), in: Capsule())
            .modifier(AidenSummaryChipHitArea())
    }
}

/// The chip is 36pt tall; the extra hit area brings it to 44.
private struct AidenSummaryChipHitArea: ViewModifier {
    func body(content: Content) -> some View {
        content
            .padding(.vertical, 4)
            .contentShape(Rectangle())
            .padding(.vertical, -4)
    }
}

/// Summary chips side by side, falling back to one per line when they don't
/// fit across (large text, a narrow column).
struct AidenSummaryChipRow<Content: View>: View {
    @ViewBuilder let content: () -> Content

    init(@ViewBuilder content: @escaping () -> Content) {
        self.content = content
    }

    var body: some View {
        ViewThatFits(in: .horizontal) {
            HStack(spacing: AidenSpacing.s) { content() }
            VStack(alignment: .leading, spacing: AidenSpacing.s) { content() }
        }
    }
}

#Preview("Summary chips") {
    VStack(alignment: .leading, spacing: AidenSpacing.l) {
        AidenSummaryChipRow {
            AidenSummaryChip(symbol: "doc.on.doc", title: "3 files changed") {}
            AidenSummaryChip(symbol: "link", title: "2 sources") {}
        }
        AidenSummaryChip(symbol: "calendar", title: "Used Calendar")
    }
    .padding()
}
