import SwiftUI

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
