import SwiftUI

/// What the top of a Bot's chat says before anyone has typed: who the Bot is,
/// where it runs and what it keeps, and when the conversation began.
enum AidenBotIntroCopy {
    /// "Runs on Studio Mac · Remembers what you tell it". The machine part
    /// needs a name for the Bot's machine; the memory part needs a machine
    /// that keeps Bot memory. Nil when neither is known.
    static func subtitle(machine: String?, remembers: Bool) -> String? {
        var parts: [String] = []
        if let machine = machine?.trimmingCharacters(in: .whitespacesAndNewlines), !machine.isEmpty {
            parts.append("Runs on \(machine)")
        }
        if remembers { parts.append("Remembers what you tell it") }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }

    /// "Today 9:41 AM", "Yesterday 9:41 AM", "Nov 20, 9:41 AM", or with the
    /// year for a conversation from another year.
    static func timestamp(_ date: Date, now: Date, calendar: Calendar = .current, locale: Locale = .current) -> String {
        let clock = date.formatted(
            Date.FormatStyle(date: .omitted, time: .shortened, locale: locale, calendar: calendar, timeZone: calendar.timeZone)
        )
        if calendar.isDate(date, inSameDayAs: now) { return "Today \(clock)" }
        if let yesterday = calendar.date(byAdding: .day, value: -1, to: now), calendar.isDate(date, inSameDayAs: yesterday) {
            return "Yesterday \(clock)"
        }
        var day = Date.FormatStyle(locale: locale, calendar: calendar, timeZone: calendar.timeZone).month(.abbreviated).day()
        if calendar.component(.year, from: date) != calendar.component(.year, from: now) {
            day = day.year()
        }
        return "\(date.formatted(day)), \(clock)"
    }

    /// When the conversation began: its first message's time. A transcript
    /// with no dated message (an empty one, or one from a Mac that sends no
    /// times) has none.
    static func startedAt(_ entries: [AidenBotSessionEntry]) -> Date? {
        for entry in entries {
            if case let .message(message) = entry, let date = message.createdAt?.date { return date }
        }
        return nil
    }

    /// The composer's resting line: "Message Meal Planner".
    static func composerPlaceholder(name: String?) -> String {
        guard let name = name?.trimmingCharacters(in: .whitespacesAndNewlines), !name.isEmpty else { return "Message" }
        return "Message \(name)"
    }
}

/// The Bot speaks first: its face, large, over its name in a pill, what it
/// can do, and when the conversation began. It is the transcript's first
/// row, so it scrolls away with the oldest messages while the bar keeps the
/// small avatar and name.
struct AidenBotIntroHeader<Avatar: View>: View {
    let name: String
    var subtitle: String?
    var timestamp: String?
    /// The Bot's face at the side it is given.
    @ViewBuilder let avatar: (CGFloat) -> Avatar

    @Environment(\.aidenPalette) private var palette
    @ScaledMetric(relativeTo: .largeTitle) private var avatarSize: CGFloat = 72

    /// The sprite's size, capped so the largest text sizes still leave room for the chat.
    static func avatarSide(scaled: CGFloat) -> CGFloat { min(max(scaled, 56), 112) }

    var body: some View {
        VStack(spacing: AidenSpacing.s) {
            let side = Self.avatarSide(scaled: avatarSize)
            avatar(side)
                .frame(width: side, height: side)
                .padding(.bottom, AidenSpacing.xs)
                .accessibilityHidden(true)
            Text(name)
                .aidenType(.rowTitle)
                .fontWeight(.semibold)
                .foregroundStyle(palette.foreground)
                .lineLimit(2)
                .multilineTextAlignment(.center)
                .padding(.horizontal, AidenSpacing.l)
                .padding(.vertical, AidenSpacing.s)
                .background(palette.raised, in: Capsule())
            if let subtitle {
                Text(subtitle)
                    .aidenType(.footnote)
                    .foregroundStyle(palette.secondary)
                    .multilineTextAlignment(.center)
            }
            if let timestamp {
                Text(timestamp)
                    .aidenType(.footnote)
                    .foregroundStyle(palette.secondary)
                    .padding(.top, AidenSpacing.l)
            }
        }
        .frame(maxWidth: .infinity)
        .padding(.top, AidenSpacing.l)
        .padding(.bottom, AidenSpacing.s)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(.isHeader)
        .accessibilityIdentifier("bot-intro-header")
    }
}

#Preview("Intro") {
    AidenBotIntroHeader(
        name: "Meal Planner",
        subtitle: AidenBotIntroCopy.subtitle(machine: "Studio Mac", remembers: true),
        timestamp: "Today 9:41 AM"
    ) { _ in
        Circle().fill(.quaternary)
    }
    .padding()
}
