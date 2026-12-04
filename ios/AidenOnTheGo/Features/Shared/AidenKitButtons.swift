import SwiftUI

// The new direction's capsule buttons: one primary solid fill per surface
// (Start chat, Commit, Allow once, Turn on) and soft fills for everything
// beside it (Cancel, Review, Deny, Delete Bot). Every kind keeps a 44pt hit
// area, and none draws a border: state is the fill alone.

/// What a capsule button is painted with.
enum AidenCapsuleButtonKind: Sendable, CaseIterable {
    /// The palette's solid accent fill: the one action a surface leads with.
    case primary
    /// The secondary ink softly over the surface: Cancel, Review, Deny.
    case soft
    /// The raised card colour, for a button on a grey bubble (a suggestion).
    case raised
    /// The danger tint softly with danger text: Delete Bot, Forget.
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
    @Environment(\.isEnabled) private var isEnabled
    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        label
            .aidenType(.rowTitle)
            .fontWeight(.semibold)
            .lineLimit(2)
            .multilineTextAlignment(.center)
            .foregroundStyle(foreground)
            .padding(.horizontal, AidenSpacing.l)
            .padding(.vertical, AidenSpacing.s + 2)
            .frame(maxWidth: fullWidth ? .infinity : nil, minHeight: AidenSettingsTokens.minimumHitSize)
            .background(fill, in: Capsule())
            .contentShape(Capsule())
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
        case .soft:
            return palette.foreground.opacity(isPressed ? 0.16 : 0.08)
        case .raised:
            return isPressed ? AidenSettingsTokens.pressedFill(palette) : AidenSettingsTokens.cardFill(palette)
        case .softDanger:
            return palette.danger.opacity(isPressed ? 0.22 : AidenPalette.statusChipFillOpacity)
        }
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
