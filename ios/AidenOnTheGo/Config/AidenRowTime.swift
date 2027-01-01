import Foundation

/// The short time at a list row's trailing edge: "Now", "5m", "3h", then the
/// clock for earlier today, "Yesterday", and a date after that. The one rule
/// for every list, so two rows of the same age never read differently.
/// (`AidenInboxDuration` is for how long something has been waiting or running.)
enum AidenRowTime {
    /// Past this many hours the clock says more than a count does.
    static let relativeHours = 6

    static func text(for date: Date, now: Date, calendar: Calendar = .current) -> String {
        switch age(of: date, now: now, calendar: calendar) {
        case .now: String(localized: "Now")
        case let .minutes(count): duration(.seconds(count * 60), unit: .minutes, width: .narrow, calendar: calendar)
        case let .hours(count): duration(.seconds(count * 3600), unit: .hours, width: .narrow, calendar: calendar)
        case .today: clock(date, calendar: calendar)
        case .yesterday: String(localized: "Yesterday")
        case let .day(includesYear): day(date, month: .abbreviated, includesYear: includesYear, calendar: calendar)
        }
    }

    /// The same time in words that read well aloud: "5 minutes ago".
    static func spoken(for date: Date, now: Date, calendar: Calendar = .current) -> String {
        switch age(of: date, now: now, calendar: calendar) {
        case .now: String(localized: "Just now")
        case let .minutes(count):
            String(localized: "\(duration(.seconds(count * 60), unit: .minutes, width: .wide, calendar: calendar)) ago")
        case let .hours(count):
            String(localized: "\(duration(.seconds(count * 3600), unit: .hours, width: .wide, calendar: calendar)) ago")
        case .today: clock(date, calendar: calendar)
        case .yesterday: String(localized: "Yesterday")
        case let .day(includesYear): day(date, month: .wide, includesYear: includesYear, calendar: calendar)
        }
    }

    /// The time for a row that already stands under its day: how long ago
    /// while it's today, then the clock.
    static func underDay(_ date: Date, now: Date, calendar: Calendar = .current) -> (text: String, spoken: String) {
        if date > now || calendar.isDate(date, inSameDayAs: now) {
            return (text(for: date, now: now, calendar: calendar), spoken(for: date, now: now, calendar: calendar))
        }
        let time = clock(date, calendar: calendar)
        return (time, time)
    }

    private enum Age {
        case now, minutes(Int), hours(Int), today, yesterday, day(includesYear: Bool)
    }

    private static func age(of date: Date, now: Date, calendar: Calendar) -> Age {
        // A computer's clock can run a little ahead of the phone's.
        let minutes = Int(now.timeIntervalSince(date) / 60)
        if minutes < 1 { return .now }
        if minutes < 60 { return .minutes(minutes) }
        if minutes < relativeHours * 60 { return .hours(minutes / 60) }
        let days = calendar.dateComponents(
            [.day], from: calendar.startOfDay(for: date), to: calendar.startOfDay(for: now)
        ).day ?? 0
        switch days {
        case ..<1: return .today
        case 1: return .yesterday
        default: return .day(includesYear: !calendar.isDate(date, equalTo: now, toGranularity: .year))
        }
    }

    private static func duration(
        _ duration: Duration,
        unit: Duration.UnitsFormatStyle.Unit,
        width: Duration.UnitsFormatStyle.UnitWidth,
        calendar: Calendar
    ) -> String {
        duration.formatted(.units(allowed: [unit], width: width).locale(calendar.locale ?? .current))
    }

    private static func clock(_ date: Date, calendar: Calendar) -> String {
        date.formatted(style(calendar).hour().minute())
    }

    private static func day(
        _ date: Date,
        month: Date.FormatStyle.Symbol.Month,
        includesYear: Bool,
        calendar: Calendar
    ) -> String {
        let base = style(calendar).month(month).day()
        return date.formatted(includesYear ? base.year() : base)
    }

    static func style(_ calendar: Calendar) -> Date.FormatStyle {
        var style = Date.FormatStyle()
        style.calendar = calendar
        style.timeZone = calendar.timeZone
        style.locale = calendar.locale ?? .current
        return style
    }
}
