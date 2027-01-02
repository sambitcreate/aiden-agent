import SwiftUI

/// The soft wash a Bot's colour lays over the page behind its profile header
/// and the steps that make a new Bot.
enum AidenBotTint {
    /// How much of the Bot's colour the wash takes at the top, light and dark.
    static let lightStrength = 0.24
    static let darkStrength = 0.18
    /// The least contrast text on the wash keeps (WCAG AA body text).
    static let minimumTextContrast = 4.5

    /// The wash's colour: the page background with some of the Bot's colour
    /// mixed in. A colour strong enough to pull primary text under 4.5:1 is
    /// mixed in more lightly, so the name and heading on it always read.
    static func washHex(_ color: AidenBotAvatarColor, palette: AidenPalette, isDark: Bool) -> String {
        let base = AidenSettingsTokens.pageBackgroundHex(palette)
        let tint = String(format: "#%06X", color.rgb)
        var strength = isDark ? darkStrength : lightStrength
        while strength > 0.001 {
            let mixed = Color.mixHex(base, tint, fraction: strength)
            if Color.contrastRatio(palette.foregroundHex, mixed) >= minimumTextContrast
                && Color.contrastRatio(palette.secondaryHex, mixed) >= 3 {
                return mixed
            }
            strength -= 0.02
        }
        return base
    }

    static func wash(_ color: AidenBotAvatarColor, palette: AidenPalette, isDark: Bool) -> Color {
        Color(aidenHex: washHex(color, palette: palette, isDark: isDark))
    }

    /// Secondary text moved toward the foreground one percent at a time until
    /// it holds 4.5:1 on `washHex`. A hex that already passes does not move.
    static func secondaryTextHex(on washHex: String, palette: AidenPalette) -> String {
        for step in 0...100 {
            let moved = Color.mixHex(palette.secondaryHex, palette.foregroundHex, fraction: Double(step) / 100)
            if Color.contrastRatio(moved, washHex) >= minimumTextContrast { return moved }
        }
        return palette.foregroundHex
    }

    static func secondaryText(on washHex: String, palette: AidenPalette) -> Color {
        Color(aidenHex: secondaryTextHex(on: washHex, palette: palette))
    }
}

/// The soft top-down wash from a Bot's colour into the page background.
struct AidenBotTintWash: View {
    let color: AidenBotAvatarColor
    /// Where along the wash's height the tint finishes fading into the page.
    var fadeStop: CGFloat = 1

    @Environment(\.aidenPalette) private var palette
    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        let wash = AidenBotTint.wash(color, palette: palette, isDark: colorScheme == .dark)
        let page = AidenSettingsTokens.pageBackground(palette)
        LinearGradient(
            stops: [
                .init(color: wash, location: 0),
                .init(color: page, location: fadeStop),
            ],
            startPoint: .top,
            endPoint: .bottom
        )
        .aidenAnimation(.change, value: color)
        .accessibilityHidden(true)
    }
}

/// The top of a Bot's profile: its face, its name, what it's for, and a quiet
/// line when there is something to say about it ("Working", "Active 2 hr. ago"),
/// on a soft wash of its own colour fading into the page.
struct AidenBotProfileHeader: View {
    static let faceSize: CGFloat = 88

    let avatar: AidenBotSemanticAvatar
    let name: String
    var purpose: String = ""
    var stateLine: String?
    var state: AidenBotAvatarState?
    /// Draws its own wash behind the header. Set false when the caller wraps
    /// both the header and action controls in a shared top wash.
    var drawsWash = true
    /// Draws the avatar instead of the semantic one, at the size given: a
    /// Bot's own photo. The wash still takes the semantic colour.
    var avatarContent: ((CGFloat) -> AnyView)?

    @Environment(\.aidenPalette) private var palette
    @Environment(\.colorScheme) private var colorScheme
    @ScaledMetric(relativeTo: .largeTitle) private var avatarScale: CGFloat = 1

    var body: some View {
        let color = avatar.recipe.color
        let washHex = AidenBotTint.washHex(color, palette: palette, isDark: colorScheme == .dark)
        let secondary = AidenBotTint.secondaryText(on: washHex, palette: palette)
        let size = Self.faceSize * min(avatarScale, 1.6)
        let header = VStack(spacing: AidenSpacing.m) {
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
                        .foregroundStyle(secondary)
                }
                if let stateLine {
                    Text(verbatim: stateLine)
                        .aidenType(.footnote)
                        .foregroundStyle(secondary)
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

        if drawsWash {
            header
                .padding(.horizontal, AidenSpacing.l)
                .padding(.vertical, AidenSpacing.xl)
                .background {
                    AidenBotTintWash(color: color)
                        .ignoresSafeArea(edges: .top)
                }
        } else {
            header
        }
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
