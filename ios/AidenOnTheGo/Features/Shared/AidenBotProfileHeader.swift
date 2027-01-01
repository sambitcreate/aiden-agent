import SwiftUI

/// The soft wash a new Bot's colour lays over the page it's made on.
enum AidenBotTint {
    /// How much of the Bot's colour the wash takes at the top, light and dark.
    static let lightStrength = 0.24
    static let darkStrength = 0.18
    /// The least contrast the page's text keeps on the wash (WCAG AA body text).
    static let minimumTextContrast = 4.5

    /// The wash's colour: the page canvas with some of the Bot's colour mixed
    /// in. A colour strong enough to pull the text under 4.5:1 is mixed in
    /// more lightly, so the name and line on it always read.
    static func washHex(_ color: AidenBotAvatarColor, palette: AidenPalette, isDark: Bool) -> String {
        let tint = String(format: "#%06X", color.rgb)
        var strength = isDark ? darkStrength : lightStrength
        while strength > 0 {
            let mixed = Color.mixHex(palette.canvasHex, tint, fraction: strength)
            if Color.contrastRatio(palette.foregroundHex, mixed) >= minimumTextContrast
                && Color.contrastRatio(palette.secondaryHex, mixed) >= 3 {
                return mixed
            }
            strength -= 0.02
        }
        return palette.canvasHex
    }
}

/// The top of a Bot's profile: its face, its name, what it's for, and a quiet
/// line when there is something to say about it ("Working", "Active 2 hr. ago").
struct AidenBotProfileHeader: View {
    static let faceSize: CGFloat = 88

    let avatar: AidenBotSemanticAvatar
    let name: String
    var purpose: String = ""
    var stateLine: String?
    var state: AidenBotAvatarState?
    /// Draws the avatar instead of the semantic one, at the size given: a
    /// Bot's own photo.
    var avatarContent: ((CGFloat) -> AnyView)?

    @Environment(\.aidenPalette) private var palette
    @ScaledMetric(relativeTo: .largeTitle) private var avatarScale: CGFloat = 1

    var body: some View {
        let size = Self.faceSize * min(avatarScale, 1.6)
        VStack(spacing: AidenSpacing.m) {
            if let avatarContent {
                avatarContent(size)
            } else {
                AidenBotSemanticAvatarView(
                    avatar: avatar,
                    name: name,
                    size: size,
                    isDecorative: true,
                    state: state
                )
            }
            VStack(spacing: AidenSpacing.xs) {
                Text(verbatim: name)
                    .aidenType(.pageTitle)
                    .foregroundStyle(palette.foreground)
                    .accessibilityAddTraits(.isHeader)
                if !purpose.isEmpty {
                    Text(verbatim: purpose)
                        .aidenType(.rowValue)
                        .foregroundStyle(palette.secondary)
                }
                if let stateLine {
                    Text(verbatim: stateLine)
                        .aidenType(.footnote)
                        .foregroundStyle(palette.secondary)
                        .aidenValueTransition()
                        .transition(.opacity)
                }
            }
            .multilineTextAlignment(.center)
        }
        .frame(maxWidth: .infinity)
        .aidenAnimation(.change, value: stateLine)
        .accessibilityElement(children: .combine)
        .accessibilityValue(state?.accessibilityValue.map { Text($0) } ?? Text(""))
    }
}

#Preview("Bot profile header") {
    ScrollView {
        VStack(spacing: AidenSpacing.xxl) {
            AidenBotProfileHeader(
                avatar: .recipe(AidenBotAvatarRecipe(shape: .orb, color: .sky)),
                name: "Relay",
                purpose: "Keeps the release on track",
                stateLine: "Working",
                state: .writing
            )
            AidenBotProfileHeader(
                avatar: .recipe(AidenBotAvatarRecipe(shape: .drop, color: .coral)),
                name: "Courier",
                purpose: "Receipts and travel papers"
            )
        }
    }
}
