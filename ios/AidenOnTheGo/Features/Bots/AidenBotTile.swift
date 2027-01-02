import SwiftUI

/// The status on a Bot's row. The list knows whether a turn runs, whether the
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
        case .working: .working
        case .paused, .idle: .neutral
        }
    }

}

extension AidenBotHomeRow {
    /// The prompt a Bot with no messages yet shows.
    static let greeting = "Say hello"

    /// How long a clean finish reads as Done before the row rests as Idle.
    static let doneWindow: TimeInterval = 24 * 60 * 60

    /// The status as of now.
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
            || conversation?.activityState == .waitingForApproval {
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

    /// What follows the status word: the last message or what the person is
    /// waited on, or, for a Bot nobody has talked to yet, what it's for. Words
    /// that would only repeat the status say what it's for instead.
    var tileSummary: String { tileSummary(now: .now) }

    func tileSummary(now: Date) -> String {
        let shown = preview
        let repeatsStatus = switch tileStatus(now: now) {
        case .needsYou: shown == AidenBotSessionCopy.waitingForYou
        case .paused: shown == AidenBotSessionCopy.pausedSubtitle
        case .working, .done, .failed, .idle: false
        }
        guard repeatsStatus || shown == Self.greeting else { return shown }
        let purpose = bot.purpose.trimmingCharacters(in: .whitespacesAndNewlines)
        if !purpose.isEmpty { return purpose }
        return repeatsStatus ? "" : shown
    }

    /// The coloured word the row draws. A resting Bot needs none, and a clean
    /// finish is no alarm, so it stays quiet.
    func tileWord(now: Date) -> AidenRowStatus? {
        let status = tileStatus(now: now)
        return switch status {
        case .idle: nil
        case .done: AidenRowStatus(status.label, tone: .neutral)
        case .working, .needsYou, .paused, .failed: AidenRowStatus(status.label, tone: status.tone)
        }
    }

    /// When the Bot last did something, from a host that says (`bot:last-active`).
    /// Nothing is guessed from when its settings or its chat last changed.
    func tileTime(now: Date) -> (shown: String, spoken: String)? {
        if tileStatus(now: now) == .working {
            return (String(localized: "Now"), String(localized: "Active now"))
        }
        guard let lastActive = bot.lastActiveAt else { return nil }
        return (
            AidenRowTime.text(for: lastActive, now: now),
            String(localized: "Last active \(AidenRowTime.spoken(for: lastActive, now: now))")
        )
    }

    /// What VoiceOver reads for a row: "Meal Planner, Working, Planned 5 dinners".
    var tileAccessibilityLabel: String { tileAccessibilityLabel(now: .now) }

    func tileAccessibilityLabel(now: Date) -> String {
        [bot.name, tileStatus(now: now).label, tileSummary(now: now)].filter { !$0.isEmpty }.joined(separator: ", ")
    }
}

/// One Bot on the Bots list: its face, its name, how it is and what it last
/// said on one quiet line, and when it was last active.
struct AidenBotTile<Avatar: View>: View {
    let row: AidenBotHomeRow
    var isSelected = false
    /// The Bot's face at the side it is given.
    @ViewBuilder let avatar: (CGFloat) -> Avatar

    @Environment(\.aidenPalette) private var palette
    @ScaledMetric(relativeTo: .body) private var faceSize = AidenBotRowMetrics.face

    var body: some View {
        let now = Date.now
        let side = min(faceSize, AidenBotRowMetrics.largestFace)
        let summary = row.tileSummary(now: now)
        let time = row.tileTime(now: now)
        AidenTextRow(
            title: row.bot.name,
            status: row.tileWord(now: now),
            detail: summary.isEmpty ? nil : summary,
            time: time?.shown,
            leading: { avatar(side).frame(width: side, height: side) }
        )
        .background(
            palette.softFill.opacity(isSelected ? 1 : 0),
            in: RoundedRectangle(cornerRadius: AidenRadius.control, style: .continuous)
        )
        .contentShape(.contextMenuPreview, RoundedRectangle(cornerRadius: AidenRadius.control, style: .continuous))
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(row.tileAccessibilityLabel(now: now))
        .accessibilityValue(time?.spoken ?? "")
        .accessibilityHint("Opens the chat")
        .accessibilityAddTraits(isSelected ? [.isButton, .isSelected] : .isButton)
    }
}

/// A Bot row's face, shared with the row of a Bot on its way and the skeleton,
/// so one turns into the other without moving.
enum AidenBotRowMetrics {
    static let face: CGFloat = 44
    static let largestFace: CGFloat = 64
}

/// "Start from a template", after the Bots: one row that opens the Mac's presets.
struct AidenBotTemplatesRow: View {
    /// The machine the templates come from, named when other machines' Bots show too.
    var machine: String? = nil
    let action: () -> Void

    @Environment(\.aidenPalette) private var palette

    var body: some View {
        Button(action: action) {
            HStack(spacing: AidenSpacing.m) {
                Text(verbatim: AidenBotGalleryCopy.templateCaption(machine: machine))
                    .aidenType(.rowTitle)
                    .foregroundStyle(palette.foreground)
                    .multilineTextAlignment(.leading)
                    .frame(maxWidth: .infinity, alignment: .leading)
                AidenDisclosureMark()
                    .foregroundStyle(palette.secondary)
            }
            .padding(.horizontal, AidenSpacing.s)
            .padding(.vertical, AidenSpacing.s)
            .frame(minHeight: AidenSettingsTokens.rowMinHeight)
            .contentShape(Rectangle())
        }
        .buttonStyle(AidenTextRowButtonStyle())
        .padding(.horizontal, AidenSpacing.m)
        .accessibilityHint("Opens the templates")
        .accessibilityIdentifier("bots-templates")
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

enum AidenBotGalleryCopy {
    /// The templates' heading, which names their machine when others show too.
    static func templateCaption(machine: String?) -> String {
        let name = machine?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        return name.isEmpty ? "Start from a template" : "Start from a template on \(name)"
    }
}
