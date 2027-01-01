import Foundation

/// The frequency choices, in the order the editor offers them.
enum AidenBotRoutineFrequency: String, CaseIterable, Identifiable {
    case once, daily, weekdays, weekly, monthly

    var id: String { rawValue }

    var title: String {
        switch self {
        case .once: "Once"
        case .daily: "Every day"
        case .weekdays: "Weekdays"
        case .weekly: "Weekly"
        case .monthly: "Monthly"
        }
    }
}

/// Local edits to one routine. Times stay 24-hour `HH:MM` strings so the
/// draft maps exactly onto the wire schedule.
struct AidenBotRoutineDraft: Equatable {
    var name = ""
    var message = ""
    var frequency: AidenBotRoutineFrequency = .daily
    var hour = 8
    var minute = 0
    var weekdays: Set<Int> = [1]
    var dayOfMonth = 1
    var onceDate = Date()
    var enabled = true

    init() {}

    init(routine: AidenBotRoutine) {
        name = routine.name
        message = routine.message
        enabled = routine.enabled
        guard let schedule = routine.schedule else { return }
        apply(schedule)
    }

    /// The editor prefilled from a Mac suggestion. Nothing exists on the Mac
    /// until the person saves it.
    init(suggestion: AidenBotRoutineSuggestion) {
        name = suggestion.name
        message = suggestion.prompt
        apply(suggestion.schedule)
    }

    private mutating func apply(_ schedule: AidenBotRoutineSchedule) {
        let parts = schedule.time.split(separator: ":").compactMap { Int($0) }
        if parts.count == 2 { hour = parts[0]; minute = parts[1] }
        switch schedule {
        case let .once(date, _):
            frequency = .once
            onceDate = Self.dateFormatter.date(from: date) ?? Date()
        case .daily: frequency = .daily
        case .weekdays: frequency = .weekdays
        case let .weekly(days, _):
            frequency = .weekly
            weekdays = Set(days)
        case let .monthly(day, _):
            frequency = .monthly
            dayOfMonth = day
        }
    }

    var time: String { String(format: "%02d:%02d", hour, minute) }

    func schedule() throws -> AidenBotRoutineSchedule {
        let schedule: AidenBotRoutineSchedule = switch frequency {
        case .once: .once(date: Self.dateFormatter.string(from: onceDate), time: time)
        case .daily: .daily(time: time)
        case .weekdays: .weekdays(time: time)
        case .weekly: .weekly(days: weekdays.sorted(), time: time)
        case .monthly: .monthly(day: dayOfMonth, time: time)
        }
        return try schedule.validated()
    }

    func createRequest(timezone: String = TimeZone.current.identifier) throws -> AidenBotRoutineCreateRequest {
        try AidenBotRoutineCreateRequest(
            name: name.trimmingCharacters(in: .whitespacesAndNewlines),
            schedule: schedule(),
            message: message.trimmingCharacters(in: .whitespacesAndNewlines),
            timezone: timezone
        )
    }

    /// The fields that changed, or nil when nothing did.
    func updateRequest(comparedTo routine: AidenBotRoutine) throws -> AidenBotRoutineUpdateRequest? {
        let nextName = name.trimmingCharacters(in: .whitespacesAndNewlines)
        let nextMessage = message.trimmingCharacters(in: .whitespacesAndNewlines)
        let nextSchedule = try schedule()
        let changedName = nextName == routine.name ? nil : nextName
        let changedMessage = nextMessage == routine.message ? nil : nextMessage
        let changedSchedule = nextSchedule == routine.schedule ? nil : nextSchedule
        guard changedName != nil || changedMessage != nil || changedSchedule != nil else { return nil }
        return try AidenBotRoutineUpdateRequest(
            name: changedName,
            schedule: changedSchedule,
            message: changedMessage,
            timezone: changedSchedule == nil ? nil : TimeZone.current.identifier
        )
    }

    var isSaveable: Bool { (try? createRequest()) != nil }

    static let dateFormatter: DateFormatter = {
        let formatter = DateFormatter()
        formatter.calendar = Calendar(identifier: .gregorian)
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.dateFormat = "yyyy-MM-dd"
        return formatter
    }()
}
