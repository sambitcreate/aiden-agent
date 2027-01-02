import SwiftUI

/// A small card that asks before something that can't be undone ("Delete
/// Relay?", "Forget Studio Mac?"): the question, what happens, then the action
/// with Cancel under it. A destructive action is red words on the soft fill;
/// any other takes the solid primary.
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
        VStack(spacing: 0) {
            // At the largest text sizes the words are taller than a phone. They
            // scroll, and the buttons stay in sight under them.
            ViewThatFits(in: .vertical) {
                words
                ScrollView { words }
                    .scrollBounceBehavior(.basedOnSize)
            }
            buttons
                .layoutPriority(1)
        }
        .background(AidenSettingsTokens.cardFill(palette), in: RoundedRectangle(cornerRadius: AidenRadius.card, style: .continuous))
        .clipShape(RoundedRectangle(cornerRadius: AidenRadius.card, style: .continuous))
        .frame(maxWidth: 340)
        .accessibilityElement(children: .contain)
    }

    private var words: some View {
        VStack(alignment: .leading, spacing: AidenSpacing.s) {
            Text(title)
                .aidenType(.rowTitle)
                .fontWeight(.semibold)
                .foregroundStyle(palette.foreground)
                .accessibilityAddTraits(.isHeader)
            if let message {
                Text(message)
                    .aidenType(.control)
                    .foregroundStyle(palette.secondary)
            }
        }
        .fixedSize(horizontal: false, vertical: true)
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, AidenSpacing.xl)
        .padding(.top, AidenSpacing.xxl)
        .padding(.bottom, AidenSpacing.s)
    }

    private var buttons: some View {
        VStack(spacing: AidenSpacing.s) {
            Button(action: onConfirm) { Text(confirmTitle) }
                .buttonStyle(AidenCapsuleButtonStyle(kind: isDestructive ? .softDanger : .primary, fullWidth: true))
            Button(action: onCancel) { Text(cancelTitle) }
                .buttonStyle(AidenCapsuleButtonStyle(kind: .soft, fullWidth: true))
        }
        .padding(.horizontal, AidenSpacing.xl)
        .padding(.top, AidenSpacing.m)
        .padding(.bottom, AidenSpacing.xl)
    }
}

extension View {
    /// Shows `card` over this view on a scrim while `isPresented` is true.
    /// Tapping the scrim or the escape gesture cancels. The card rises a little
    /// as it fades in, or only fades under Reduce Motion.
    func aidenConfirmOverlay<Card: View>(isPresented: Bool, onDismiss: @escaping () -> Void, @ViewBuilder card: () -> Card) -> some View {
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
                            .allowsHitTesting(isPresented)
                            .accessibilityHidden(true)
                            .transition(.opacity)
                        card
                            .padding(AidenSpacing.xxl)
                            .allowsHitTesting(isPresented)
                            .accessibilityAddTraits(.isModal)
                            .accessibilityAction(.escape, onDismiss)
                            .transition(.aidenArrive(reduceMotion: reduceMotion))
                            // A leaving view loses its place in the stack, and the
                            // scrim would darken the card as both fade.
                            .zIndex(1)
                    }
                }
                .aidenAnimation(.change, value: isPresented)
            }
            .preference(key: AidenPageScrimPreference.self, value: isPresented)
    }
}

/// True while a page is under a scrim, for chrome drawn over the page.
struct AidenPageScrimPreference: PreferenceKey {
    static let defaultValue = false
    static func reduce(value: inout Bool, nextValue: () -> Bool) { value = value || nextValue() }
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
        AidenConfirmCard(title: "Turn on Sunday routine?", confirmTitle: "Turn on", isDestructive: false, onCancel: {}, onConfirm: {})
    }
    .padding()
}
