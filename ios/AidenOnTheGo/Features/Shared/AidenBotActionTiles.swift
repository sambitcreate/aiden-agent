import SwiftUI

/// One of a Bot profile's quick actions (Chat, Memory, Routines; or Files,
/// Git, Artifacts on a workspace).
struct AidenBotActionTile: Identifiable {
    let id: String
    let symbol: String
    let title: LocalizedStringKey
    var badge: String?
    /// A tile that can't be used here stays in place, dimmed.
    var isEnabled: Bool
    let action: () -> Void

    init(
        id: String, symbol: String, title: LocalizedStringKey, badge: String? = nil,
        isEnabled: Bool = true, action: @escaping () -> Void
    ) {
        self.id = id
        self.symbol = symbol
        self.title = title
        self.badge = badge
        self.isEnabled = isEnabled
        self.action = action
    }
}

/// A row of equal-width raised squircle tiles, each a symbol over its title.
/// At accessibility text sizes the tiles stack into full-width rows so no
/// title is cut short.
struct AidenBotActionTiles: View {
    let tiles: [AidenBotActionTile]

    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    init(_ tiles: [AidenBotActionTile]) {
        self.tiles = tiles
    }

    var body: some View {
        if dynamicTypeSize.isAccessibilitySize {
            VStack(spacing: AidenSpacing.s) {
                ForEach(tiles) { AidenBotActionTileButton(tile: $0, isStacked: true) }
            }
        } else {
            HStack(spacing: AidenSpacing.s) {
                ForEach(tiles) { AidenBotActionTileButton(tile: $0, isStacked: false) }
            }
        }
    }
}

private struct AidenBotActionTileButton: View {
    let tile: AidenBotActionTile
    let isStacked: Bool
    /// Every symbol takes the same height, so a tall glyph (a raised hand)
    /// never pushes its title below its neighbours'.
    @ScaledMetric(relativeTo: .title3) private var symbolHeight: CGFloat = 26

    var body: some View {
        Button(action: tile.action) {
            if isStacked {
                HStack(spacing: AidenSpacing.m) {
                    Image(systemName: tile.symbol).accessibilityHidden(true)
                    Text(tile.title).frame(maxWidth: .infinity, alignment: .leading)
                    badgeView
                }
                .padding(.horizontal, AidenSpacing.l)
            } else {
                VStack(spacing: AidenSpacing.xs) {
                    Image(systemName: tile.symbol)
                        .font(.title3)
                        .frame(height: symbolHeight)
                        .accessibilityHidden(true)
                    Text(tile.title)
                        .lineLimit(1)
                        .minimumScaleFactor(0.8)
                }
                .overlay(alignment: .topTrailing) { badgeView.offset(x: 18, y: -8) }
                .padding(.horizontal, AidenSpacing.s)
            }
        }
        .buttonStyle(AidenBotActionTileStyle(isStacked: isStacked))
        .disabled(!tile.isEnabled)
        .opacity(tile.isEnabled ? 1 : 0.45)
        .accessibilityValue(tile.badge.map { Text(verbatim: $0) } ?? Text(""))
    }

    @ViewBuilder private var badgeView: some View {
        if let badge = tile.badge {
            AidenStatusChip("\(badge)", tone: .accent)
                .accessibilityHidden(true)
        }
    }
}

private struct AidenBotActionTileStyle: ButtonStyle {
    let isStacked: Bool
    @Environment(\.aidenPalette) private var palette

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .aidenType(.footnote)
            .fontWeight(.medium)
            .foregroundStyle(palette.foreground)
            .frame(maxWidth: .infinity, minHeight: isStacked ? AidenSettingsTokens.rowMinHeight : 72)
            .background(
                configuration.isPressed
                    ? AidenSettingsTokens.pressedFill(palette) : AidenSettingsTokens.cardFill(palette),
                in: RoundedRectangle(cornerRadius: AidenRadius.control + 4, style: .continuous)
            )
            .contentShape(RoundedRectangle(cornerRadius: AidenRadius.control + 4, style: .continuous))
    }
}

#Preview("Bot action tiles") {
    VStack(spacing: AidenSpacing.l) {
        AidenBotActionTiles([
            AidenBotActionTile(id: "chat", symbol: "bubble.left", title: "Chat") {},
            AidenBotActionTile(id: "memory", symbol: "sdcard", title: "Memory", badge: "12") {},
            AidenBotActionTile(id: "routines", symbol: "calendar.badge.clock", title: "Routines") {},
        ])
        AidenBotActionTiles([
            AidenBotActionTile(id: "files", symbol: "folder", title: "Files") {},
            AidenBotActionTile(id: "git", symbol: "arrow.triangle.branch", title: "Git", badge: "3") {},
            AidenBotActionTile(id: "artifacts", symbol: "square.on.square", title: "Artifacts") {},
        ])
    }
    .padding()
}
