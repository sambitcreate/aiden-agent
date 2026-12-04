import SwiftUI

/// A quiet receipt line in a chat for something a Bot or the person did:
/// "Saved to memory: no mushrooms", "Routine turned on". A small symbol and
/// secondary text, with an optional trailing action (Undo, Open). It never
/// draws a bubble or a border, so it reads as a note between messages.
struct AidenInlineActionRow: View {
    let symbol: String
    let text: LocalizedStringKey
    var actionTitle: LocalizedStringKey?
    var isBusy = false
    var action: (() -> Void)?

    @Environment(\.aidenPalette) private var palette

    init(
        symbol: String,
        text: LocalizedStringKey,
        actionTitle: LocalizedStringKey? = nil,
        isBusy: Bool = false,
        action: (() -> Void)? = nil
    ) {
        self.symbol = symbol
        self.text = text
        self.actionTitle = actionTitle
        self.isBusy = isBusy
        self.action = action
    }

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: AidenSpacing.s) {
            Image(systemName: symbol)
                .aidenType(.footnote)
                .foregroundStyle(palette.secondary)
                .accessibilityHidden(true)
            Text(text)
                .aidenType(.footnote)
                .foregroundStyle(palette.secondary)
                .frame(maxWidth: .infinity, alignment: .leading)
            if isBusy {
                ProgressView()
                    .controlSize(.mini)
                    .accessibilityLabel("Working")
            } else if let actionTitle, let action {
                Button(action: action) {
                    Text(actionTitle)
                        .aidenType(.footnote)
                        .fontWeight(.semibold)
                        .foregroundStyle(palette.foreground)
                        .frame(minHeight: AidenSettingsTokens.minimumHitSize)
                        .padding(.horizontal, AidenSpacing.xs)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .padding(.vertical, -AidenSpacing.m)
                .accessibilityLabel(Text(actionTitle))
                .accessibilityHint(Text(text))
            }
        }
        .padding(.vertical, AidenSpacing.xs)
        .accessibilityElement(children: .contain)
    }
}

#Preview("Inline action") {
    VStack(alignment: .leading, spacing: AidenSpacing.m) {
        AidenInlineActionRow(symbol: "sdcard", text: "Saved to memory: no mushrooms")
        AidenInlineActionRow(symbol: "calendar.badge.clock", text: "Routine turned on", actionTitle: "Undo") {}
        AidenInlineActionRow(symbol: "sdcard", text: "Forgetting “no mushrooms”", isBusy: true)
    }
    .padding()
}
