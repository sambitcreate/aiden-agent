import SwiftUI

/// A row of Bot looks to choose from when making or editing a Bot, with a
/// trailing "More" that opens the full shape and colour picker. The chosen
/// look sits on a raised square; nothing gets a border. Each look is a 44pt+
/// button that VoiceOver reads by shape and colour with the selected trait.
struct AidenBotLookPicker: View {
    let looks: [AidenBotAvatarRecipe]
    @Binding var selection: AidenBotAvatarRecipe
    var onMore: (() -> Void)?

    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?
    @ScaledMetric(relativeTo: .body) private var cell: CGFloat = 52

    /// A spread of shapes, each in a different colour: the first row a new Bot offers.
    static let defaultLooks: [AidenBotAvatarRecipe] = [
        AidenBotAvatarRecipe(shape: .orb, color: .sky),
        AidenBotAvatarRecipe(shape: .drop, color: .mint),
        AidenBotAvatarRecipe(shape: .hex, color: .sun),
        AidenBotAvatarRecipe(shape: .wisp, color: .lilac),
        AidenBotAvatarRecipe(shape: .cloud, color: .coral),
        AidenBotAvatarRecipe(shape: .squircle, color: .aqua),
    ]

    init(looks: [AidenBotAvatarRecipe] = Self.defaultLooks, selection: Binding<AidenBotAvatarRecipe>, onMore: (() -> Void)? = nil) {
        self.looks = looks
        _selection = selection
        self.onMore = onMore
    }

    var body: some View {
        ViewThatFits(in: .horizontal) {
            row.frame(maxWidth: .infinity)
            ScrollView(.horizontal, showsIndicators: false) { row }.scrollClipDisabled()
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Look")
    }

    private var row: some View {
        HStack(spacing: AidenSpacing.s) {
            ForEach(looks.indices, id: \.self) { index in
                lookButton(looks[index])
            }
            if let onMore {
                Button(action: onMore) {
                    Image(systemName: "ellipsis")
                        .aidenType(.rowTitle)
                        .fontWeight(.semibold)
                        .foregroundStyle(palette.foreground)
                        .frame(width: cell, height: cell)
                        .background(palette.foreground.opacity(0.08), in: RoundedRectangle(cornerRadius: AidenRadius.control, style: .continuous))
                        .contentShape(RoundedRectangle(cornerRadius: AidenRadius.control, style: .continuous))
                }
                .buttonStyle(AidenPressStyle())
                .accessibilityLabel("More looks")
            }
        }
        .padding(.vertical, AidenSpacing.xs)
    }

    private func lookButton(_ look: AidenBotAvatarRecipe) -> some View {
        let isSelected = look == selection
        return Button {
            guard !isSelected else { return }
            haptics?.play(.selection)
            withAidenMotion(.choose, reduceMotion: reduceMotion) { selection = look }
        } label: {
            AidenBotSemanticAvatarView(avatar: .recipe(look), name: "", size: cell * 0.72)
                .frame(width: cell, height: cell)
                .background(
                    RoundedRectangle(cornerRadius: AidenRadius.control, style: .continuous)
                        .fill(isSelected ? AidenSettingsTokens.cardFill(palette) : Color.clear)
                )
                .contentShape(RoundedRectangle(cornerRadius: AidenRadius.control, style: .continuous))
        }
        .buttonStyle(AidenPressStyle())
        .accessibilityLabel(Text(verbatim: "\(look.shape.displayName), \(look.color.displayName)"))
        .accessibilityAddTraits(isSelected ? .isSelected : [])
    }
}

#Preview("Look picker") {
    @Previewable @State var look = AidenBotLookPicker.defaultLooks[1]
    VStack {
        AidenBotLookPicker(selection: $look, onMore: {})
    }
    .padding()
}
