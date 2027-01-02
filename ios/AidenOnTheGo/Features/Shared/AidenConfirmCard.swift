import SwiftUI

/// A small centred card that asks before something that can't be undone
/// ("Delete Relay?", "Forget Studio Mac?"), with Cancel and the action side
/// by side. A destructive action takes the soft danger fill; any other the
/// solid primary. At accessibility text sizes the two buttons stack.
struct AidenConfirmCard: View {
    let title: LocalizedStringKey
    var message: LocalizedStringKey?
    let confirmTitle: LocalizedStringKey
    var cancelTitle: LocalizedStringKey = "Cancel"
    var isDestructive = true
    let onCancel: () -> Void
    let onConfirm: () -> Void

    @Environment(\.aidenPalette) private var palette

    init(
        title: LocalizedStringKey,
        message: LocalizedStringKey? = nil,
        confirmTitle: LocalizedStringKey,
        cancelTitle: LocalizedStringKey = "Cancel",
        isDestructive: Bool = true,
        onCancel: @escaping () -> Void,
        onConfirm: @escaping () -> Void
    ) {
        self.title = title
        self.message = message
        self.confirmTitle = confirmTitle
        self.cancelTitle = cancelTitle
        self.isDestructive = isDestructive
        self.onCancel = onCancel
        self.onConfirm = onConfirm
    }

    var body: some View {
        VStack(spacing: AidenSpacing.l) {
            VStack(spacing: AidenSpacing.xs) {
                Text(title)
                    .aidenType(.rowTitle)
                    .fontWeight(.semibold)
                    .foregroundStyle(palette.foreground)
                    .accessibilityAddTraits(.isHeader)
                if let message {
                    Text(message)
                        .aidenType(.footnote)
                        .foregroundStyle(palette.secondary)
                }
            }
            .multilineTextAlignment(.center)
            .frame(maxWidth: .infinity)
            ViewThatFits(in: .horizontal) {
                HStack(spacing: AidenSpacing.s) { buttons }
                VStack(spacing: AidenSpacing.s) { buttons }
            }
        }
        .padding(AidenSpacing.xl)
        .background(
            AidenSettingsTokens.cardFill(palette),
            in: RoundedRectangle(cornerRadius: AidenRadius.card, style: .continuous)
        )
        .frame(maxWidth: 340)
        .accessibilityElement(children: .contain)
    }

    @ViewBuilder private var buttons: some View {
        Button(action: onCancel) { Text(cancelTitle) }
            .buttonStyle(AidenCapsuleButtonStyle(kind: .soft, fullWidth: true))
        Button(action: onConfirm) { Text(confirmTitle) }
            .buttonStyle(AidenCapsuleButtonStyle(kind: isDestructive ? .softDanger : .primary, fullWidth: true))
    }
}

extension View {
    /// Shows `card` over this view on a scrim while `isPresented` is true.
    /// Tapping the scrim or the escape gesture cancels. The card arrives with
    /// a short spring, or a fade under Reduce Motion.
    func aidenConfirmOverlay<Card: View>(
        isPresented: Bool, onDismiss: @escaping () -> Void, @ViewBuilder card: () -> Card
    ) -> some View {
        modifier(AidenConfirmOverlayModifier(isPresented: isPresented, onDismiss: onDismiss, card: card()))
    }
}

private struct AidenConfirmOverlayModifier<Card: View>: ViewModifier {
    let isPresented: Bool
    let onDismiss: () -> Void
    let card: Card

    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion

    func body(content: Content) -> some View {
        content
            .overlay {
                ZStack {
                    if isPresented {
                        palette.scrim
                            .ignoresSafeArea()
                            .onTapGesture(perform: onDismiss)
                            .accessibilityHidden(true)
                            .transition(.opacity)
                        card
                            .padding(AidenSpacing.xxl)
                            .accessibilityAddTraits(.isModal)
                            .accessibilityAction(.escape, onDismiss)
                            .transition(reduceMotion ? .opacity : .scale(scale: 0.94).combined(with: .opacity))
                    }
                }
                .animation(reduceMotion ? .easeOut(duration: 0.15) : .snappy(duration: 0.22), value: isPresented)
            }
    }
}

#Preview("Confirm card") {
    VStack(spacing: AidenSpacing.l) {
        AidenConfirmCard(
            title: "Delete Relay?",
            message: "Its chats stay in Chats. Its memory and routines are removed.",
            confirmTitle: "Delete Bot",
            onCancel: {},
            onConfirm: {}
        )
        AidenConfirmCard(
            title: "Turn on Sunday routine?", confirmTitle: "Turn on", isDestructive: false, onCancel: {}, onConfirm: {}
        )
    }
    .padding()
}
