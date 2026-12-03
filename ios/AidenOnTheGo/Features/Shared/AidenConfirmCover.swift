import SwiftUI

extension View {
    /// `aidenConfirmOverlay` over the whole window: the scrim dims the
    /// navigation and tab bars too, and nothing behind the card (Back, the
    /// toolbar, the tabs) can be tapped while it asks. A clear full-screen
    /// cover holds it, as the drawer and dock recents do, so UIKit also takes
    /// the page out of VoiceOver's reach. The card runs its own short
    /// entrance and exit; the cover comes and goes without the system slide.
    func aidenConfirmCover<Card: View>(
        isPresented: Bool,
        onDismiss: @escaping () -> Void,
        @ViewBuilder card: @escaping () -> Card
    ) -> some View {
        modifier(AidenConfirmCoverModifier(isPresented: isPresented, onDismiss: onDismiss, card: card))
    }
}

private struct AidenConfirmCoverModifier<Card: View>: ViewModifier {
    let isPresented: Bool
    let onDismiss: () -> Void
    let card: () -> Card

    /// Up from the moment the card is asked for until it has faded out.
    @State private var coverIsUp = false

    func body(content: Content) -> some View {
        content
            .fullScreenCover(isPresented: $coverIsUp) {
                AidenConfirmCoverStage(
                    isPresented: isPresented,
                    onDismiss: onDismiss,
                    onGone: { coverIsUp = false },
                    card: card
                )
                .presentationBackground(.clear)
            }
            .transaction(value: coverIsUp) { $0.disablesAnimations = true }
            .onChange(of: isPresented, initial: true) { _, shown in
                if shown { coverIsUp = true }
            }
    }
}

/// The cover's content: the card on its scrim, which leaves before the cover does.
private struct AidenConfirmCoverStage<Card: View>: View {
    let isPresented: Bool
    let onDismiss: () -> Void
    let onGone: () -> Void
    let card: () -> Card

    @Environment(\.aidenReduceMotion) private var reduceMotion
    @State private var isShown = false
    /// Bumped on every show and hide, so a fade that a new show overtook
    /// doesn't take the cover down under it.
    @State private var change = 0

    var body: some View {
        Color.clear
            .ignoresSafeArea()
            .aidenConfirmOverlay(isPresented: isShown, onDismiss: onDismiss, card: card)
            .onAppear { show(isPresented) }
            .onChange(of: isPresented) { _, shown in show(shown) }
    }

    private func show(_ shown: Bool) {
        change &+= 1
        guard !shown else {
            isShown = true
            return
        }
        let hiding = change
        withAnimation(reduceMotion ? .easeOut(duration: 0.15) : .snappy(duration: 0.22)) {
            isShown = false
        } completion: {
            if change == hiding { onGone() }
        }
    }
}
