import SwiftUI

/// The chip on a Bot's tile. The list knows whether a turn runs, whether the
/// person is waited on and whether the Bot is paused; from revision 71
/// (`bot:last-active`) it also knows when the Bot last did something and
/// whether its last turn failed, which gives Done and Failed. An older host
/// sends neither, and its quiet Bots rest as Idle.
enum AidenBotTileStatus: Equatable {
    case working
    case needsYou
    case paused
    case done
    case failed
    case idle

    var label: String {
        switch self {
        case .working: "Working"
        case .needsYou: "Needs you"
        case .paused: "Paused"
        case .done: "Done"
        case .failed: "Failed"
        case .idle: "Idle"
        }
    }

    var tone: AidenStatusTone {
        switch self {
        case .needsYou: .warning
        case .done: .success
        case .failed: .danger
        case .working, .paused, .idle: .neutral
        }
    }

    var symbol: String? {
        switch self {
        case .working: "circle.dotted"
        case .paused: "pause.fill"
        case .done: "checkmark"
        case .failed: "exclamationmark.triangle.fill"
        case .needsYou, .idle: nil
        }
    }
}

extension AidenBotHomeRow {
    /// The prompt a Bot with no messages yet shows.
    static let greeting = "Say hello"

    /// How long a clean finish reads as Done before the tile rests as Idle.
    static let doneWindow: TimeInterval = 24 * 60 * 60

    /// The chip as of now.
    var tileStatus: AidenBotTileStatus { tileStatus(now: .now) }

    /// A Bot the person paused stays paused whatever else it holds; then a
    /// wait on the person (an approval, a question, a missing model); then a
    /// running turn. A quiet Bot whose last turn failed says Failed; one that
    /// was active in the last day and whose last turn did not fail or get
    /// stopped says Done. Anything else rests as Idle: an interrupted turn or
    /// a Bot that can't run (its preview says so), a turn the person stopped,
    /// and every quiet Bot on a host older than revision 71.
    func tileStatus(now: Date) -> AidenBotTileStatus {
        if bot.paused || bot.sessionState == .paused { return .paused }
        if bot.needsYou || bot.sessionState == .needsModel
            || conversation?.activityState == .waitingForApproval
        {
            return .needsYou
        }
        if isWorking { return .working }
        if bot.sessionState == .interrupted || bot.sessionState == .unavailable { return .idle }
        if bot.lastTurnEnd == .failed { return .failed }
        // A stopped turn, or an ending this client doesn't know, is no Done.
        guard !bot.lastTurnEndedUncleanly, let lastActive = bot.lastActiveAt else { return .idle }
        let age = now.timeIntervalSince(lastActive)
        return age >= -60 && age < Self.doneWindow ? .done : .idle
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
    var tileAccessibilityLabel: String { tileAccessibilityLabel(now: .now) }

    func tileAccessibilityLabel(now: Date) -> String {
        [bot.name, tileStatus(now: now).label, tileSummary].joined(separator: ", ")
    }
}

/// A Bot tile's colours. The wash is the Bot's colour over the page, as
/// strong as the profile header's, so every tile reads as that Bot's. The
/// tile's small text then adapts to the wash rather than the wash fading out
/// for it: the summary's secondary colour moves toward the foreground just
/// far enough for 4.5:1, and the chip's status colours are worked out with the
/// wash as their ground.
struct AidenBotTileColors: Equatable {
    let washHex: String
    /// The page's palette with the wash as its canvas and raised surface.
    let palette: AidenPalette

    init(_ color: AidenBotAvatarColor, palette page: AidenPalette, isDark: Bool) {
        let wash = AidenBotTint.washHex(color, palette: page, isDark: isDark)
        washHex = wash
        palette = AidenPalette(
            canvasHex: wash,
            sidebarHex: page.sidebarHex,
            raisedHex: wash,
            foregroundHex: page.foregroundHex,
            secondaryHex: Self.readable(page.secondaryHex, toward: page.foregroundHex, on: wash),
            accentHex: page.accentHex,
            successHex: page.successHex,
            warningHex: page.warningHex,
            dangerHex: page.dangerHex,
            activityHex: page.activityHex
        )
    }

    /// `hex` moved toward `target` one percent at a time until it keeps 4.5:1
    /// on `ground`. A hex that already passes does not move.
    static func readable(_ hex: String, toward target: String, on ground: String) -> String {
        for step in 0...100 {
            let moved = Color.mixHex(hex, target, fraction: Double(step) / 100)
            if Color.contrastRatio(moved, ground) >= AidenBotTint.minimumTextContrast { return moved }
        }
        return target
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
        let colors = AidenBotTileColors(
            row.bot.avatar.semantic.recipe.color, palette: palette, isDark: colorScheme == .dark
        )
        VStack(alignment: .leading, spacing: AidenSpacing.xs) {
            HStack(alignment: .top, spacing: AidenSpacing.s) {
                avatar(side)
                    .frame(width: side, height: side)
                    .accessibilityHidden(true)
                Spacer(minLength: 0)
                AidenStatusChip(LocalizedStringKey(status.label), tone: status.tone, symbol: status.symbol)
                    .environment(\.aidenPalette, colors.palette)
            }
            Spacer(minLength: AidenSpacing.l)
            Text(row.bot.name)
                .aidenType(.rowTitle)
                .fontWeight(.semibold)
                .foregroundStyle(palette.foreground)
                .lineLimit(2)
            Text(row.tileSummary)
                .aidenType(.footnote)
                .foregroundStyle(colors.palette.secondary)
                .lineLimit(2, reservesSpace: true)
        }
        .padding(AidenSpacing.l)
        .frame(maxWidth: .infinity, minHeight: 156, alignment: .topLeading)
        .background {
            let shape = RoundedRectangle(cornerRadius: AidenRadius.card, style: .continuous)
            shape.fill(Color(aidenHex: colors.washHex))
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
    /// The machine the templates come from, named when other machines' Bots show too.
    var machine: String? = nil
    let onUse: (AidenBotPreset) -> Void

    var body: some View {
        AidenSettingsSection(LocalizedStringKey(AidenBotGalleryCopy.templateCaption(machine: machine))) {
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

/// Where a Bots home that lists machines shows the templates. They come from
/// the active machine and make a Bot there, so they show once: after every
/// machine under All, or under that machine when it's the one chosen.
enum AidenBotTemplatePlacement {
    static func shows(filter: AidenMachineFilter, listedMachines: [String], activeMachine: String?) -> Bool {
        guard let activeMachine else { return false }
        switch filter {
        case .all: return listedMachines.contains(activeMachine)
        case .machine(let shown): return shown == activeMachine
        }
    }
}

/// Two columns of tiles, one at the largest text sizes.
enum AidenBotGalleryLayout {
    static func columns(isAccessibilitySize: Bool) -> [GridItem] {
        Array(
            repeating: GridItem(.flexible(), spacing: AidenSpacing.m, alignment: .top),
            count: isAccessibilitySize ? 1 : 2
        )
    }
}

/// The line under the Bots title.
enum AidenBotGalleryCopy {
    /// The templates' heading, which names their machine when others show too.
    static func templateCaption(machine: String?) -> String {
        let name = machine?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        return name.isEmpty ? "Start from a template" : "Start from a template on \(name)"
    }

    /// "3 Bots on Studio Mac", "1 Bot on Studio Mac", "5 Bots on 2 computers".
    /// Nil before there are Bots to count.
    static func subtitle(botCount: Int, machines: [String]) -> String? {
        guard botCount > 0 else { return nil }
        let bots = botCount == 1 ? "1 Bot" : "\(botCount) Bots"
        let named =
            machines
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }
        switch Set(named).count {
        case 0: return bots
        case 1: return "\(bots) on \(named[0])"
        case let count: return "\(bots) on \(count) computers"
        }
    }
}
