import SwiftUI

/// The soft wash a Bot's colour lays over the page behind its profile header.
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
                && Color.contrastRatio(palette.secondaryHex, mixed) >= 3
            {
                return mixed
            }
            strength -= 0.02
        }
        return palette.canvasHex
    }
}

/// The top of a Bot's profile: its avatar large on a wash of its own colour
/// that fades into the page, its name, and one line under it ("Working on
/// Release notes", "Idle · Studio Mac"). The wash stops where the page's
/// cards begin, so the cards below sit on the plain page.
struct AidenBotProfileHeader: View {
    let avatar: AidenBotSemanticAvatar
    let name: String
    var line: String?
    var state: AidenBotAvatarState?
    var avatarSize: CGFloat = 96
    /// Draws the avatar instead of the semantic one, at the size given: a
    /// Bot's own photo. The wash still takes the semantic colour.
    var avatarContent: ((CGFloat) -> AnyView)?

    @Environment(\.aidenPalette) private var palette
    @Environment(\.colorScheme) private var colorScheme
    @ScaledMetric(relativeTo: .largeTitle) private var avatarScale: CGFloat = 1

    init(
        avatar: AidenBotSemanticAvatar,
        name: String,
        line: String? = nil,
        state: AidenBotAvatarState? = nil,
        avatarSize: CGFloat = 96,
        avatarContent: ((CGFloat) -> AnyView)? = nil
    ) {
        self.avatar = avatar
        self.name = name
        self.line = line
        self.state = state
        self.avatarSize = avatarSize
        self.avatarContent = avatarContent
    }

    var body: some View {
        let wash = Color(
            aidenHex: AidenBotTint.washHex(avatar.recipe.color, palette: palette, isDark: colorScheme == .dark))
        let page = AidenSettingsTokens.pageBackground(palette)
        let size = min(avatarSize * avatarScale, avatarSize * 1.6)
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
                    .aidenType(.statHero)
                    .foregroundStyle(palette.foreground)
                    .multilineTextAlignment(.center)
                    .accessibilityAddTraits(.isHeader)
                if let line {
                    Text(verbatim: line)
                        .aidenType(.rowValue)
                        .foregroundStyle(palette.secondary)
                        .multilineTextAlignment(.center)
                }
            }
        }
        .padding(.top, AidenSpacing.xxl)
        .padding(.bottom, AidenSpacing.xl)
        .padding(.horizontal, AidenSpacing.l)
        .frame(maxWidth: .infinity)
        .background(
            LinearGradient(colors: [wash, page], startPoint: .top, endPoint: .bottom)
                .ignoresSafeArea(edges: .top)
                .accessibilityHidden(true)
        )
        .accessibilityElement(children: .combine)
        .accessibilityValue(state?.accessibilityValue.map { Text($0) } ?? Text(""))
    }
}

#Preview("Bot profile header") {
    ScrollView {
        VStack(spacing: 0) {
            AidenBotProfileHeader(
                avatar: .recipe(AidenBotAvatarRecipe(shape: .orb, color: .sky)),
                name: "Relay",
                line: "Working on Release notes",
                state: .writing
            )
            AidenBotProfileHeader(
                avatar: .recipe(AidenBotAvatarRecipe(shape: .drop, color: .coral)),
                name: "Courier",
                line: "Idle · Studio Mac"
            )
        }
    }
}
