import SwiftUI

// The new direction's capsule buttons: one primary solid fill per surface
// (Start chat, Commit, Allow once, Turn on) and soft fills for everything
// beside it (Cancel, Review, Deny, Delete Bot). Every kind keeps a 44pt hit
// area, a full-width one 50pt, and none draws a border: state is the fill alone.

/// What a capsule button is painted with.
enum AidenCapsuleButtonKind: Sendable, CaseIterable {
    /// The palette's solid accent fill: the one action a surface leads with.
    case primary
    /// The palette's neutral soft fill: Cancel, Review, Deny.
    case soft
    /// The raised card colour, for a button on a grey bubble (a suggestion).
    case raised
    /// Danger text on the neutral soft fill: Delete Bot, Forget. The word is
    /// the warning, so the button stays as quiet as the ones beside it.
    case softDanger
}

/// A capsule button. `fullWidth` stretches it across its container, as the
/// bottom action of a sheet or card does.
struct AidenCapsuleButtonStyle: ButtonStyle {
    var kind: AidenCapsuleButtonKind = .primary
    var fullWidth = false

    func makeBody(configuration: Configuration) -> some View {
        AidenCapsuleButtonBody(
            label: configuration.label,
            isPressed: configuration.isPressed,
            kind: kind,
            fullWidth: fullWidth
        )
    }
}

private struct AidenCapsuleButtonBody<Label: View>: View {
    let label: Label
    let isPressed: Bool
    let kind: AidenCapsuleButtonKind
    let fullWidth: Bool

    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.isEnabled) private var isEnabled
    @Environment(\.colorScheme) private var colorScheme

    private static var fullWidthMinHeight: CGFloat { 50 }

    var body: some View {
        label
            .aidenType(.rowTitle)
            .fontWeight(.semibold)
            .lineLimit(2)
            .multilineTextAlignment(.center)
            .foregroundStyle(foreground)
            // A full-width label is centred in more room than it needs; the
            // smaller inset keeps three across from wrapping.
            .padding(.horizontal, fullWidth ? AidenSpacing.s : AidenSpacing.l)
            .padding(.vertical, AidenSpacing.s + 2)
            .frame(
                maxWidth: fullWidth ? .infinity : nil,
                minHeight: fullWidth ? Self.fullWidthMinHeight : AidenSettingsTokens.minimumHitSize
            )
            .background(fill, in: Capsule())
            .contentShape(Capsule())
            // The fill also changes under the finger, which is all that shows
            // it under Reduce Motion.
            .scaleEffect(isPressed && !reduceMotion ? 0.97 : 1)
            .aidenAnimation(.press, value: isPressed)
    }

    private var foreground: Color {
        guard isEnabled else { return palette.secondary }
        return switch kind {
        case .primary: Color(aidenHex: palette.solidFill(.accent).contentHex)
        case .soft, .raised: palette.foreground
        case .softDanger: palette.dangerText
        }
    }

    private var fill: Color {
        guard isEnabled else { return palette.foreground.opacity(colorScheme == .dark ? 0.18 : 0.12) }
        switch kind {
        case .primary:
            let solid = palette.solidFill(.accent)
            return Color(aidenHex: isPressed ? solid.pressedHex : solid.fillHex)
        case .soft, .softDanger:
            return isPressed ? palette.foreground.opacity(2 * AidenPalette.softFillOpacity) : palette.softFill
        case .raised:
            return isPressed ? AidenSettingsTokens.pressedFill(palette) : AidenSettingsTokens.cardFill(palette)
        }
    }
}

/// One of a few short choices in a row that scrolls sideways: a search scope,
/// the computer a list is for. The chosen one sits on a soft pill in semibold;
/// the rest are plain quiet words. Each is a 44pt target that VoiceOver reads
/// with the selected trait.
struct AidenChoicePill: View {
    let title: LocalizedStringKey
    let isSelected: Bool
    let action: () -> Void

    @Environment(\.aidenPalette) private var palette
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?

    init(_ title: LocalizedStringKey, isSelected: Bool, action: @escaping () -> Void) {
        self.title = title
        self.isSelected = isSelected
        self.action = action
    }

    var body: some View {
        Button {
            guard !isSelected else { return }
            haptics?.play(.selection)
            action()
        } label: {
            Text(title)
                .aidenType(.control)
                .fontWeight(isSelected ? .semibold : .regular)
                .foregroundStyle(isSelected ? palette.foreground : palette.secondary)
                .padding(.horizontal, AidenSpacing.l)
                .frame(minHeight: AidenSettingsTokens.minimumHitSize)
                .background(palette.softFill.opacity(isSelected ? 1 : 0), in: Capsule())
                .contentShape(Capsule())
                .aidenAnimation(.choose, value: isSelected)
        }
        .buttonStyle(AidenPressStyle())
        .accessibilityAddTraits(isSelected ? .isSelected : [])
    }
}

/// The one thing on a page that can't be undone (Delete routine, Forget this
/// computer), as plain red words at the end of the scroll. It never confirms by
/// itself: the caller shows an `AidenConfirmCard`.
struct AidenDangerTextRow: View {
    let title: LocalizedStringKey
    let action: () -> Void
    @Environment(\.aidenPalette) private var palette

    init(_ title: LocalizedStringKey, action: @escaping () -> Void) {
        self.title = title
        self.action = action
    }

    var body: some View {
        Button(role: .destructive, action: action) {
            Text(title)
                .aidenType(.rowTitle)
                .foregroundStyle(palette.dangerText)
                .multilineTextAlignment(.leading)
                .padding(.horizontal, AidenSettingsTokens.captionHPadding)
                .frame(maxWidth: .infinity, minHeight: AidenSettingsTokens.minimumHitSize, alignment: .leading)
                .contentShape(Rectangle())
        }
        .buttonStyle(AidenPressStyle(scale: 1))
    }
}

extension View {
    /// Pins `content` (a Commit or Start chat button) to the bottom of a page,
    /// over the page background, so the list scrolls under it and the button
    /// stays above the home indicator.
    func aidenBottomActionBar<Bar: View>(@ViewBuilder _ content: @escaping () -> Bar) -> some View {
        modifier(AidenBottomActionBarModifier(bar: content))
    }
}

private struct AidenBottomActionBarModifier<Bar: View>: ViewModifier {
    @ViewBuilder let bar: () -> Bar
    @Environment(\.aidenPalette) private var palette

    func body(content: Content) -> some View {
        content.safeAreaInset(edge: .bottom, spacing: 0) {
            bar()
                .padding(.horizontal, AidenSpacing.l)
                .padding(.top, AidenSpacing.s)
                .padding(.bottom, AidenSpacing.s)
                .frame(maxWidth: AidenSettingsTokens.readableWidth)
                .frame(maxWidth: .infinity)
                .background(AidenSettingsTokens.pageBackground(palette).ignoresSafeArea(edges: .bottom))
        }
    }
}

#Preview("Capsule buttons") {
    VStack(spacing: AidenSpacing.m) {
        ForEach(AidenCapsuleButtonKind.allCases, id: \.self) { kind in
            Button("\(String(describing: kind))") {}
                .buttonStyle(AidenCapsuleButtonStyle(kind: kind, fullWidth: true))
        }
        Button("Disabled") {}
            .buttonStyle(AidenCapsuleButtonStyle())
            .disabled(true)
    }
    .padding()
}
