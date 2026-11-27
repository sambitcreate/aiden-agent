import SwiftUI

/// The chip on a Bot's tile. The list knows whether a turn runs, whether the
/// person is waited on and whether the Bot is paused; it doesn't know how a
/// turn ended, so there is no Done here yet.
enum AidenBotTileStatus: Equatable {
    case working
    case needsYou
    case paused
    case idle

    var label: String {
        switch self {
        case .working: "Working"
        case .needsYou: "Needs you"
        case .paused: "Paused"
        case .idle: "Idle"
        }
    }

    var tone: AidenStatusTone {
        self == .needsYou ? .warning : .neutral
    }

    var symbol: String? {
        switch self {
        case .working: "circle.dotted"
        case .paused: "pause.fill"
        case .needsYou, .idle: nil
        }
    }
}

extension AidenBotHomeRow {
    /// The prompt a Bot with no messages yet shows.
    static let greeting = "Say hello"

    /// A Bot the person paused stays paused whatever else it holds; then a
    /// wait on the person (an approval, a question, a missing model); then a
    /// running turn. An interrupted turn rests as Idle, and its preview says so.
    var tileStatus: AidenBotTileStatus {
        if bot.paused || bot.sessionState == .paused { return .paused }
        if bot.needsYou || bot.sessionState == .needsModel
            || conversation?.activityState == .waitingForApproval {
            return .needsYou
        }
        return isWorking ? .working : .idle
    }

    /// The tile's two lines under the name: the last message or what the
    /// person is waited on, or, for a Bot nobody has talked to yet, what it's for.
    var tileSummary: String {
        let shown = preview
        guard shown == Self.greeting else { return shown }
        let purpose = bot.purpose.trimmingCharacters(in: .whitespacesAndNewlines)
        return purpose.isEmpty ? shown : purpose
    }

    /// What VoiceOver reads for a tile: "Meal Planner, Working, Planned 5 dinners".
    var tileAccessibilityLabel: String {
        [bot.name, tileStatus.label, tileSummary].joined(separator: ", ")
    }
}

/// One Bot on the Bots gallery: its sprite and chip on a wash of its own
/// colour, its name, and two lines of what it last said.
struct AidenBotTile<Avatar: View>: View {
    let row: AidenBotHomeRow
    var isSelected = false
    /// The Bot's face at the side it is given.
    @ViewBuilder let avatar: (CGFloat) -> Avatar

    @Environment(\.aidenPalette) private var palette
    @Environment(\.colorScheme) private var colorScheme
    @ScaledMetric(relativeTo: .title) private var avatarSize: CGFloat = 48

    var body: some View {
        let status = row.tileStatus
        let side = min(avatarSize, 72)
        VStack(alignment: .leading, spacing: AidenSpacing.xs) {
            HStack(alignment: .top, spacing: AidenSpacing.s) {
                avatar(side)
                    .frame(width: side, height: side)
                    .accessibilityHidden(true)
                Spacer(minLength: 0)
                AidenStatusChip(LocalizedStringKey(status.label), tone: status.tone, symbol: status.symbol)
            }
            Spacer(minLength: AidenSpacing.l)
            Text(row.bot.name)
                .aidenType(.rowTitle)
                .fontWeight(.semibold)
                .foregroundStyle(palette.foreground)
                .lineLimit(2)
            Text(row.tileSummary)
                .aidenType(.footnote)
                .foregroundStyle(palette.secondary)
                .lineLimit(2, reservesSpace: true)
        }
        .padding(AidenSpacing.l)
        .frame(maxWidth: .infinity, minHeight: 156, alignment: .topLeading)
        .background {
            let shape = RoundedRectangle(cornerRadius: AidenRadius.card, style: .continuous)
            shape.fill(Color(aidenHex: AidenBotTint.washHex(
                row.bot.avatar.semantic.recipe.color, palette: palette, isDark: colorScheme == .dark,
                secondaryContrast: AidenBotTint.minimumTextContrast
            )))
            if isSelected {
                shape.fill(palette.foreground.opacity(0.08))
            }
        }
        .contentShape(.rect(cornerRadius: AidenRadius.card, style: .continuous))
        .contentShape(.contextMenuPreview, RoundedRectangle(cornerRadius: AidenRadius.card, style: .continuous))
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(row.tileAccessibilityLabel)
        .accessibilityHint("Opens the chat")
        .accessibilityAddTraits(isSelected ? [.isButton, .isSelected] : .isButton)
    }
}

/// The gallery's last tile: make a new Bot.
struct AidenNewBotTile: View {
    let action: () -> Void

    @Environment(\.aidenPalette) private var palette
    @Environment(\.isEnabled) private var isEnabled
    @ScaledMetric(relativeTo: .title) private var plusSide: CGFloat = 48

    var body: some View {
        Button(action: action) {
            VStack(alignment: .leading, spacing: AidenSpacing.xs) {
                let side = min(plusSide, 72)
                Image(systemName: "plus")
                    .aidenType(.rowTitle)
                    .fontWeight(.semibold)
                    .foregroundStyle(palette.foreground)
                    .frame(width: side, height: side)
                    .background(palette.raised, in: Circle())
                    .accessibilityHidden(true)
                Spacer(minLength: AidenSpacing.l)
                Text("New Bot")
                    .aidenType(.rowTitle)
                    .fontWeight(.semibold)
                    .foregroundStyle(palette.foreground)
                Text("Name it, then tell it what you need")
                    .aidenType(.footnote)
                    .foregroundStyle(palette.secondary)
                    .lineLimit(2, reservesSpace: true)
            }
            .padding(AidenSpacing.l)
            .frame(maxWidth: .infinity, minHeight: 156, alignment: .topLeading)
            .background(palette.sidebar, in: RoundedRectangle(cornerRadius: AidenRadius.card, style: .continuous))
            .opacity(isEnabled ? 1 : 0.5)
            .contentShape(.rect(cornerRadius: AidenRadius.card, style: .continuous))
        }
        .buttonStyle(.plain)
        .accessibilityElement(children: .combine)
        .accessibilityLabel("New Bot")
        .accessibilityHint("Name it, then tell it what you need")
        .accessibilityIdentifier("bots-new-bot-tile")
    }
}

/// "Start from a template": the Mac's presets as rows. One already made into
/// a Bot opens it instead.
struct AidenBotTemplateList: View {
    let presets: [AidenBotPreset]
    let isBusy: Bool
    let canCreate: Bool
    let onUse: (AidenBotPreset) -> Void

    var body: some View {
        AidenSettingsSection("Start from a template") {
            ForEach(presets) { preset in
                let exists = preset.template?.existingBotId != nil
                AidenAvatarValueRow(
                    avatar: .recipe(preset.avatar),
                    name: preset.name,
                    subtitle: "\(preset.subtitle)",
                    value: exists ? "Open" : nil,
                    action: { onUse(preset) }
                )
                .disabled(isBusy || (!exists && !canCreate))
                .accessibilityIdentifier("bot-template-\(preset.id)")
            }
        }
    }
}

/// Two columns of tiles, one at the largest text sizes.
enum AidenBotGalleryLayout {
    static func columnCount(isAccessibilitySize: Bool) -> Int { isAccessibilitySize ? 1 : 2 }

    static func columns(isAccessibilitySize: Bool) -> [GridItem] {
        Array(
            repeating: GridItem(.flexible(), spacing: AidenSpacing.m, alignment: .top),
            count: columnCount(isAccessibilitySize: isAccessibilitySize)
        )
    }
}

/// The line under the Bots title.
enum AidenBotGalleryCopy {
    /// "3 Bots on Studio Mac", "1 Bot on Studio Mac", "5 Bots on 2 computers".
    /// Nil before there are Bots to count.
    static func subtitle(botCount: Int, machines: [String]) -> String? {
        guard botCount > 0 else { return nil }
        let bots = botCount == 1 ? "1 Bot" : "\(botCount) Bots"
        let named = machines
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }
        switch Set(named).count {
        case 0: return bots
        case 1: return "\(bots) on \(named[0])"
        case let count: return "\(bots) on \(count) computers"
        }
    }
}
