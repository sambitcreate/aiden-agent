import Foundation

extension AidenBotRoutine {
    /// What the last run came to, in the few words after the schedule: "Every
    /// day at 9:00 AM · done today". Nil before the first run.
    func lastRun(now: Date, calendar: Calendar = .current) -> AidenRowStatus? {
        guard let ran = lastRunAt?.date else { return nil }
        let day = Self.day(of: ran, now: now, calendar: calendar)
        return switch lastResult {
        case .success: AidenRowStatus(String(localized: "done \(day)"), tone: .neutral)
        case .error: AidenRowStatus(String(localized: "failed \(day)"), tone: .danger)
        case .blocked: AidenRowStatus(String(localized: "needs you"), tone: .warning)
        case .silent: AidenRowStatus(String(localized: "ran \(day), nothing to report"), tone: .neutral)
        case .skipped: AidenRowStatus(String(localized: "skipped \(day)"), tone: .neutral)
        case nil: AidenRowStatus(String(localized: "ran \(day)"), tone: .neutral)
        }
    }

    private static func day(of date: Date, now: Date, calendar: Calendar) -> String {
        if calendar.isDate(date, inSameDayAs: now) { return String(localized: "today") }
        if let yesterday = calendar.date(byAdding: .day, value: -1, to: now), calendar.isDate(date, inSameDayAs: yesterday) {
            return String(localized: "yesterday")
        }
        var style = Date.FormatStyle().month(.abbreviated).day()
        style.calendar = calendar
        style.timeZone = calendar.timeZone
        style.locale = calendar.locale ?? .current
        return date.formatted(calendar.isDate(date, equalTo: now, toGranularity: .year) ? style : style.year())
    }
}

extension AidenRowStatus {
    /// The same words standing on their own, as a row's value.
    var asValue: AidenRowStatus { AidenRowStatus(text.prefix(1).localizedUppercase + text.dropFirst(), tone: tone) }
}
