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
            Date.FormatStyle(
                date: .omitted, time: .shortened, locale: locale, calendar: calendar, timeZone: calendar.timeZone)
        )
        if calendar.isDate(date, inSameDayAs: now) { return "Today \(clock)" }
        if let yesterday = calendar.date(byAdding: .day, value: -1, to: now),
            calendar.isDate(date, inSameDayAs: yesterday)
        {
            return "Yesterday \(clock)"
        }
        var day = Date.FormatStyle(locale: locale, calendar: calendar, timeZone: calendar.timeZone).month(.abbreviated)
            .day()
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
            if case .message(let message) = entry, let date = message.createdAt?.date { return date }
        }
        return nil
    }

    /// The composer's resting line: "Message Meal Planner".
    static func composerPlaceholder(name: String?) -> String {
        guard let name = name?.trimmingCharacters(in: .whitespacesAndNewlines), !name.isEmpty else { return "Message" }
        return "Message \(name)"
    }
}

/// The line under the bar's face and name at the top of a Bot's chat: where
/// the Bot runs and what it keeps, then when the conversation began. The bar
/// already shows who the Bot is, so this row never repeats the face or name.
/// It is the transcript's first row and scrolls away with the oldest messages.
struct AidenBotIntroHeader: View {
    var subtitle: String?
    var startedAt: Date?

    @Environment(\.aidenPalette) private var palette

    var body: some View {
        VStack(spacing: AidenSpacing.xs) {
            if let subtitle {
                Text(subtitle)
                    .aidenType(.footnote)
                    .foregroundStyle(palette.secondary)
                    .multilineTextAlignment(.center)
            }
            if let startedAt {
                // Redrawn as each day begins, so "Today" turns into "Yesterday"
                // without anything else touching the chat.
                TimelineView(AidenDayChangeSchedule()) { context in
                    Text(AidenBotIntroCopy.timestamp(startedAt, now: context.date))
                        .aidenType(.footnote)
                        .foregroundStyle(palette.secondary)
                }
            }
        }
        .frame(maxWidth: .infinity)
        .padding(.horizontal, AidenSpacing.l)
        // Clear of the title bar's soft scroll edge, which fades what sits
        // just under the name capsule: at rest the line reads at full strength.
        .padding(.top, AidenSpacing.xxxl)
        .padding(.bottom, AidenSpacing.s)
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("bot-intro-header")
    }
}

/// Fires at the start of each new day in the person's calendar.
struct AidenDayChangeSchedule: TimelineSchedule {
    var calendar: Calendar = .current

    func entries(from startDate: Date, mode: TimelineScheduleMode) -> AnyIterator<Date> {
        var next: Date? = startDate
        let calendar = calendar
        return AnyIterator {
            guard let current = next else { return nil }
            next = calendar.date(byAdding: .day, value: 1, to: calendar.startOfDay(for: current))
            return current
        }
    }
}

#Preview("Intro") {
    AidenBotIntroHeader(
        subtitle: AidenBotIntroCopy.subtitle(machine: "Studio Mac", remembers: true),
        startedAt: .now
    )
    .padding()
}
