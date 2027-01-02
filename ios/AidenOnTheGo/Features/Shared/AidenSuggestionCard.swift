import SwiftUI

/// Something a Bot offers in its chat ("Sunday routine · Every Sunday at
/// 5 PM") with one action to take it up. It sits in a grey bubble, like the
/// Bot's own messages, with the action as a full-width raised capsule. A
/// suggestion that was taken shows its receipt line instead
/// (`AidenInlineActionRow`), so the card itself never shows a done state.
struct AidenSuggestionCard: View {
    let symbol: String
    let title: LocalizedStringKey
    var detail: LocalizedStringKey?
    let actionTitle: LocalizedStringKey
    /// The action is on its way; the button holds a spinner and can't be pressed again.
    var isBusy = false
    /// Shows a close button that turns the suggestion down.
    var onDismiss: (() -> Void)?
    let action: () -> Void

    @Environment(\.aidenPalette) private var palette

    init(
        symbol: String,
        title: LocalizedStringKey,
        detail: LocalizedStringKey? = nil,
        actionTitle: LocalizedStringKey,
        isBusy: Bool = false,
        onDismiss: (() -> Void)? = nil,
        action: @escaping () -> Void
    ) {
        self.symbol = symbol
        self.title = title
        self.detail = detail
        self.actionTitle = actionTitle
        self.isBusy = isBusy
        self.onDismiss = onDismiss
        self.action = action
    }

    var body: some View {
        VStack(alignment: .leading, spacing: AidenSpacing.m) {
            HStack(alignment: .firstTextBaseline, spacing: AidenSpacing.m) {
                Image(systemName: symbol)
                    .aidenType(.rowTitle)
                    .foregroundStyle(palette.secondary)
                    .accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 2) {
                    Text(title)
                        .aidenType(.rowTitle)
                        .fontWeight(.semibold)
                        .foregroundStyle(palette.foreground)
                    if let detail {
                        Text(detail)
                            .aidenType(.footnote)
                            .foregroundStyle(palette.secondary)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .accessibilityElement(children: .combine)
                if let onDismiss {
                    Button(action: onDismiss) {
                        Image(systemName: "xmark")
                            .aidenType(.footnote)
                            .fontWeight(.semibold)
                            .foregroundStyle(palette.secondary)
                            .frame(
                                width: AidenSettingsTokens.minimumHitSize, height: AidenSettingsTokens.minimumHitSize
                            )
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .padding(.vertical, -AidenSpacing.m)
                    .padding(.trailing, -AidenSpacing.m)
                    .accessibilityLabel("Not now")
                }
            }
            Button(action: action) {
                ZStack {
                    Text(actionTitle).opacity(isBusy ? 0 : 1)
                    if isBusy {
                        ProgressView().controlSize(.small)
                    }
                }
            }
            .buttonStyle(AidenCapsuleButtonStyle(kind: .raised, fullWidth: true))
            .disabled(isBusy)
            .accessibilityValue(isBusy ? Text("Working") : Text(""))
        }
        .padding(AidenSpacing.l)
        .background(palette.sidebar, in: RoundedRectangle(cornerRadius: AidenRadius.card, style: .continuous))
        .accessibilityElement(children: .contain)
    }
}

#Preview("Suggestion") {
    VStack(spacing: AidenSpacing.l) {
        AidenSuggestionCard(
            symbol: "calendar.badge.clock",
            title: "Sunday routine",
            detail: "Every Sunday at 5 PM",
            actionTitle: "Turn on"
        ) {}
        AidenSuggestionCard(
            symbol: "sdcard",
            title: "Remember this?",
            detail: "No mushrooms in any recipe",
            actionTitle: "Save to memory",
            isBusy: true,
            onDismiss: {}
        ) {}
    }
    .padding()
}
