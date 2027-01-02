import Foundation

// Contract revision 25: per-Bot routines (`bot-routines-v1`), connection
// requests (`bot-connection-requests-v1`), and starter presets
// (`bot-presets-v1`).

enum AidenBotRoutineWire {
    static let maxRoutines = 64
    static let maxNameLength = 120
    static let maxMessageLength = 32_768
    static let maxTimezoneLength = 120
    static let maxLabelLength = 200
    static let maxErrorLength = 500
    static let maxPresets = 8
    static let maxSuggestedConnections = 8

    /// 24-hour `HH:MM`.
    static func isValidTime(_ value: String) -> Bool {
        let parts = value.split(separator: ":", omittingEmptySubsequences: false)
        guard parts.count == 2, parts.allSatisfy({ $0.count == 2 && $0.allSatisfy(\.isASCIIDigit) }),
            let hour = Int(parts[0]), let minute = Int(parts[1])
        else { return false }
        return (0...23).contains(hour) && (0...59).contains(minute)
    }

    /// A real calendar `YYYY-MM-DD`.
    static func isValidDate(_ value: String) -> Bool {
        let parts = value.split(separator: "-", omittingEmptySubsequences: false)
        guard parts.count == 3, parts[0].count == 4, parts[1].count == 2, parts[2].count == 2,
            parts.allSatisfy({ $0.allSatisfy(\.isASCIIDigit) }),
            let year = Int(parts[0]), let month = Int(parts[1]), let day = Int(parts[2]),
            (1...12).contains(month), day >= 1
        else { return false }
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(identifier: "UTC")!
        guard let date = calendar.date(from: DateComponents(year: year, month: month, day: 1)),
            let days = calendar.range(of: .day, in: .month, for: date)
        else { return false }
        return days.contains(day)
    }

    static func validateTimezone(_ value: String) throws {
        guard !value.isEmpty,
            value.unicodeScalars.count <= maxTimezoneLength,
            value.trimmingCharacters(in: .whitespacesAndNewlines) == value
        else {
            throw AidenBotContractError.invalidField("timezone")
        }
    }

    static func validateText(_ value: String, field: String, maxLength: Int) throws {
        guard !value.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
            value.unicodeScalars.count <= maxLength
        else {
            throw AidenBotContractError.invalidField(field)
        }
    }
}

extension Character {
    fileprivate var isASCIIDigit: Bool { isASCII && isNumber }
}

/// Frequency-first schedule. Weekdays use Sunday = 0.
enum AidenBotRoutineSchedule: Codable, Equatable, Sendable {
    case once(date: String, time: String)
    case daily(time: String)
    case weekdays(time: String)
    case weekly(days: [Int], time: String)
    case monthly(day: Int, time: String)

    var time: String {
        switch self {
        case .once(_, let time), .daily(let time), .weekdays(let time),
            .weekly(_, let time), .monthly(_, let time):
            time
        }
    }

    /// Validates the same invariants the decoder enforces.
    func validated() throws -> Self {
        guard AidenBotRoutineWire.isValidTime(time) else {
            throw AidenBotContractError.invalidField("schedule.time")
        }
        switch self {
        case .once(let date, _):
            guard AidenBotRoutineWire.isValidDate(date) else {
                throw AidenBotContractError.invalidField("schedule.date")
            }
        case .weekly(let days, _):
            guard (1...7).contains(days.count), days == Array(Set(days)).sorted(),
                days.allSatisfy({ (0...6).contains($0) })
            else {
                throw AidenBotContractError.invalidField("schedule.days")
            }
        case .monthly(let day, _):
            guard (1...28).contains(day) else {
                throw AidenBotContractError.invalidField("schedule.day")
            }
        case .daily, .weekdays:
            break
        }
        return self
    }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        let kind = try values.decode(String.self, forKey: .kind)
        let time = try values.decode(String.self, forKey: .time)
        switch kind {
        case "once":
            try AidenBotWire.requireOnlyKeys(decoder, allowed: ["kind", "date", "time"])
            self = .once(date: try values.decode(String.self, forKey: .date), time: time)
        case "daily":
            try AidenBotWire.requireOnlyKeys(decoder, allowed: ["kind", "time"])
            self = .daily(time: time)
        case "weekdays":
            try AidenBotWire.requireOnlyKeys(decoder, allowed: ["kind", "time"])
            self = .weekdays(time: time)
        case "weekly":
            try AidenBotWire.requireOnlyKeys(decoder, allowed: ["kind", "days", "time"])
            // Like the host parser: 1–7 entries in 0...6, normalized to a
            // sorted set (duplicates and order are not errors).
            let days = try values.decode([Int].self, forKey: .days)
            guard (1...7).contains(days.count), days.allSatisfy({ (0...6).contains($0) }) else {
                throw AidenBotContractError.invalidField("schedule.days")
            }
            self = .weekly(days: Array(Set(days)).sorted(), time: time)
        case "monthly":
            try AidenBotWire.requireOnlyKeys(decoder, allowed: ["kind", "day", "time"])
            self = .monthly(day: try values.decode(Int.self, forKey: .day), time: time)
        default:
            throw AidenBotContractError.invalidField("schedule.kind")
        }
        _ = try validated()
    }

    func encode(to encoder: Encoder) throws {
        var values = encoder.container(keyedBy: CodingKeys.self)
        switch self {
        case .once(let date, let time):
            try values.encode("once", forKey: .kind)
            try values.encode(date, forKey: .date)
            try values.encode(time, forKey: .time)
        case .daily(let time):
            try values.encode("daily", forKey: .kind)
            try values.encode(time, forKey: .time)
        case .weekdays(let time):
            try values.encode("weekdays", forKey: .kind)
            try values.encode(time, forKey: .time)
        case .weekly(let days, let time):
            try values.encode("weekly", forKey: .kind)
            try values.encode(days, forKey: .days)
            try values.encode(time, forKey: .time)
        case .monthly(let day, let time):
            try values.encode("monthly", forKey: .kind)
            try values.encode(day, forKey: .day)
            try values.encode(time, forKey: .time)
        }
    }

    private enum CodingKeys: String, CodingKey {
        case kind, date, time, days, day
    }
}

enum AidenBotRoutineResult: String, Codable, Sendable {
    case success, error, silent, blocked, skipped
}

struct AidenBotRoutine: Codable, Equatable, Identifiable, Sendable {
    let id: String
    let botId: String
    let name: String
    let message: String
    /// Null only for a stored routine whose schedule became unreadable.
    let schedule: AidenBotRoutineSchedule?
    let timezone: String
    /// The host's friendly schedule text; shown as-is.
    let label: String
    let enabled: Bool
    let nextRunAt: AidenRemoteTimestamp?
    let lastRunAt: AidenRemoteTimestamp?
    let lastResult: AidenBotRoutineResult?
    let lastError: String?
    let updatedAt: AidenRemoteTimestamp
    let revision: String

    init(from decoder: Decoder) throws {
        try AidenBotWire.requireOnlyKeys(
            decoder,
            allowed: [
                "id", "botId", "name", "message", "schedule", "timezone", "label", "enabled",
                "nextRunAt", "lastRunAt", "lastResult", "lastError", "updatedAt", "revision",
            ])
        let values = try decoder.container(keyedBy: CodingKeys.self)
        id = try AidenBotWire.identifier(values, forKey: .id, maxLength: 160)
        botId = try AidenBotWire.identifier(
            values, forKey: .botId, maxLength: AidenRemoteProtocol.maxBotIdentifierLength)
        name = try AidenBotWire.requiredString(values, forKey: .name, maxLength: AidenBotRoutineWire.maxNameLength)
        message = try AidenBotWire.requiredString(
            values,
            forKey: .message,
            maxLength: AidenBotRoutineWire.maxMessageLength,
            allowEmpty: true
        )
        guard values.contains(.schedule) else { throw AidenBotContractError.invalidField("schedule") }
        schedule =
            try values.decodeNil(forKey: .schedule)
            ? nil : try values.decode(AidenBotRoutineSchedule.self, forKey: .schedule)
        timezone = try values.decode(String.self, forKey: .timezone)
        try AidenBotRoutineWire.validateTimezone(timezone)
        label = try AidenBotWire.requiredString(values, forKey: .label, maxLength: AidenBotRoutineWire.maxLabelLength)
        enabled = try values.decode(Bool.self, forKey: .enabled)
        nextRunAt = try AidenBotWire.optional(AidenRemoteTimestamp.self, from: values, forKey: .nextRunAt)
        lastRunAt = try AidenBotWire.optional(AidenRemoteTimestamp.self, from: values, forKey: .lastRunAt)
        lastResult = try AidenBotWire.optional(AidenBotRoutineResult.self, from: values, forKey: .lastResult)
        lastError = try AidenBotWire.optionalString(
            values, forKey: .lastError, maxLength: AidenBotRoutineWire.maxErrorLength)
        updatedAt = try values.decode(AidenRemoteTimestamp.self, forKey: .updatedAt)
        revision = try AidenBotWire.requiredString(
            values, forKey: .revision, maxLength: AidenRemoteProtocol.maxIdentifierLength)
    }

    func encode(to encoder: Encoder) throws {
        var values = encoder.container(keyedBy: CodingKeys.self)
        try values.encode(id, forKey: .id)
        try values.encode(botId, forKey: .botId)
        try values.encode(name, forKey: .name)
        try values.encode(message, forKey: .message)
        if let schedule {
            try values.encode(schedule, forKey: .schedule)
        } else {
            try values.encodeNil(forKey: .schedule)
        }
        try values.encode(timezone, forKey: .timezone)
        try values.encode(label, forKey: .label)
        try values.encode(enabled, forKey: .enabled)
        try values.encodeIfPresent(nextRunAt, forKey: .nextRunAt)
        try values.encodeIfPresent(lastRunAt, forKey: .lastRunAt)
        try values.encodeIfPresent(lastResult, forKey: .lastResult)
        try values.encodeIfPresent(lastError, forKey: .lastError)
        try values.encode(updatedAt, forKey: .updatedAt)
        try values.encode(revision, forKey: .revision)
    }

    private enum CodingKeys: String, CodingKey {
        case id, botId, name, message, schedule, timezone, label, enabled
        case nextRunAt, lastRunAt, lastResult, lastError, updatedAt, revision
    }
}

struct AidenBotRoutineList: Codable, Equatable, Sendable {
    let routines: [AidenBotRoutine]

    init(from decoder: Decoder) throws {
        try AidenBotWire.requireOnlyKeys(decoder, allowed: ["routines"])
        let values = try decoder.container(keyedBy: CodingKeys.self)
        routines = try values.decode([AidenBotRoutine].self, forKey: .routines)
        guard routines.count <= AidenBotRoutineWire.maxRoutines,
            Set(routines.map(\.id)).count == routines.count
        else {
            throw AidenBotContractError.invalidField("routines")
        }
    }

    private enum CodingKeys: String, CodingKey { case routines }
}

struct AidenBotRoutineCreateRequest: Codable, Equatable, Sendable {
    let name: String
    let schedule: AidenBotRoutineSchedule
    let message: String
    let timezone: String?

    init(name: String, schedule: AidenBotRoutineSchedule, message: String, timezone: String? = nil) throws {
        try AidenBotRoutineWire.validateText(name, field: "name", maxLength: AidenBotRoutineWire.maxNameLength)
        try AidenBotRoutineWire.validateText(message, field: "message", maxLength: AidenBotRoutineWire.maxMessageLength)
        if let timezone { try AidenBotRoutineWire.validateTimezone(timezone) }
        self.name = name
        self.schedule = try schedule.validated()
        self.message = message
        self.timezone = timezone
    }

    init(from decoder: Decoder) throws {
        try AidenBotWire.requireOnlyKeys(decoder, allowed: ["name", "schedule", "message", "timezone"])
        let values = try decoder.container(keyedBy: CodingKeys.self)
        try self.init(
            name: try values.decode(String.self, forKey: .name),
            schedule: try values.decode(AidenBotRoutineSchedule.self, forKey: .schedule),
            message: try values.decode(String.self, forKey: .message),
            timezone: try values.decodeIfPresent(String.self, forKey: .timezone)
        )
    }

    private enum CodingKeys: String, CodingKey { case name, schedule, message, timezone }
}

/// `PATCH /bots/{botId}/routines/{routineId}` body; at least one field.
struct AidenBotRoutineUpdateRequest: Codable, Equatable, Sendable {
    let name: String?
    let schedule: AidenBotRoutineSchedule?
    let message: String?
    let timezone: String?
    let enabled: Bool?

    init(
        name: String? = nil,
        schedule: AidenBotRoutineSchedule? = nil,
        message: String? = nil,
        timezone: String? = nil,
        enabled: Bool? = nil
    ) throws {
        guard name != nil || schedule != nil || message != nil || timezone != nil || enabled != nil else {
            throw AidenBotContractError.invalidCombination("empty routine update")
        }
        if let name {
            try AidenBotRoutineWire.validateText(name, field: "name", maxLength: AidenBotRoutineWire.maxNameLength)
        }
        if let message {
            try AidenBotRoutineWire.validateText(
                message, field: "message", maxLength: AidenBotRoutineWire.maxMessageLength)
        }
        if let timezone { try AidenBotRoutineWire.validateTimezone(timezone) }
        self.name = name
        self.schedule = try schedule?.validated()
        self.message = message
        self.timezone = timezone
        self.enabled = enabled
    }

    init(from decoder: Decoder) throws {
        try AidenBotWire.requireOnlyKeys(decoder, allowed: ["name", "schedule", "message", "timezone", "enabled"])
        let values = try decoder.container(keyedBy: CodingKeys.self)
        try self.init(
            name: try values.decodeIfPresent(String.self, forKey: .name),
            schedule: try values.decodeIfPresent(AidenBotRoutineSchedule.self, forKey: .schedule),
            message: try values.decodeIfPresent(String.self, forKey: .message),
            timezone: try values.decodeIfPresent(String.self, forKey: .timezone),
            enabled: try values.decodeIfPresent(Bool.self, forKey: .enabled)
        )
    }

    private enum CodingKeys: String, CodingKey { case name, schedule, message, timezone, enabled }
}

// MARK: - Connection requests

struct AidenBotConnectionRequest: Codable, Equatable, Sendable {
    let pluginId: String

    init(pluginId: String) throws {
        try AidenBotSessionWire.validatePluginID(pluginId, field: "pluginId")
        self.pluginId = pluginId
    }

    init(from decoder: Decoder) throws {
        try AidenBotWire.requireOnlyKeys(decoder, allowed: ["pluginId"])
        let values = try decoder.container(keyedBy: CodingKeys.self)
        try self.init(pluginId: try values.decode(String.self, forKey: .pluginId))
    }

    private enum CodingKeys: String, CodingKey { case pluginId }
}

struct AidenBotConnectionRequestReceipt: Codable, Equatable, Sendable {
    let pluginId: String
    let name: String
    let status: String

    init(from decoder: Decoder) throws {
        try AidenBotWire.requireOnlyKeys(decoder, allowed: ["pluginId", "name", "status"])
        let values = try decoder.container(keyedBy: CodingKeys.self)
        pluginId = try values.decode(String.self, forKey: .pluginId)
        try AidenBotSessionWire.validatePluginID(pluginId, field: "pluginId")
        name = try AidenBotWire.requiredString(values, forKey: .name, maxLength: 120)
        status = try values.decode(String.self, forKey: .status)
        guard status == "sent" else { throw AidenBotContractError.invalidField("status") }
    }

    private enum CodingKeys: String, CodingKey { case pluginId, name, status }
}

// MARK: - Presets

struct AidenBotConnectionChip: Codable, Equatable, Identifiable, Sendable {
    var id: String { pluginId }
    let pluginId: String
    let name: String
    let iconId: String

    init(from decoder: Decoder) throws {
        try AidenBotWire.requireOnlyKeys(decoder, allowed: ["pluginId", "name", "iconId"])
        let values = try decoder.container(keyedBy: CodingKeys.self)
        pluginId = try values.decode(String.self, forKey: .pluginId)
        try AidenBotSessionWire.validatePluginID(pluginId, field: "pluginId")
        name = try AidenBotWire.requiredString(values, forKey: .name, maxLength: 120)
        iconId = try values.decode(String.self, forKey: .iconId)
        try AidenBotSessionWire.validatePluginID(iconId, field: "iconId")
    }

    private enum CodingKeys: String, CodingKey { case pluginId, name, iconId }
}

struct AidenBotPresetRoutine: Codable, Equatable, Sendable {
    let name: String
    let label: String

    init(from decoder: Decoder) throws {
        try AidenBotWire.requireOnlyKeys(decoder, allowed: ["name", "label"])
        let values = try decoder.container(keyedBy: CodingKeys.self)
        name = try AidenBotWire.requiredString(values, forKey: .name, maxLength: AidenBotRoutineWire.maxNameLength)
        label = try AidenBotWire.requiredString(values, forKey: .label, maxLength: AidenBotRoutineWire.maxLabelLength)
    }

    private enum CodingKeys: String, CodingKey { case name, label }
}

struct AidenBotPreset: Codable, Equatable, Identifiable, Sendable {
    let id: String
    let name: String
    let subtitle: String
    let avatar: AidenBotAvatarRecipe
    let suggestedConnections: [AidenBotConnectionChip]
    let suggestedRoutine: AidenBotPresetRoutine?
    /// Revision 61 (`bot:templates`): the version, instructions, sample and the
    /// Bot it already made. Nil from an older Mac or without the opt-in.
    let template: AidenBotTemplateFields?

    init(from decoder: Decoder) throws {
        try AidenBotWire.requireOnlyKeys(
            decoder,
            allowed: [
                "id", "name", "subtitle", "avatar", "suggestedConnections", "suggestedRoutine",
                "version", "instructions", "sample", "existingBotId",
            ]
        )
        let values = try decoder.container(keyedBy: CodingKeys.self)
        id = try values.decode(String.self, forKey: .id)
        try AidenBotSessionWire.validatePluginID(id, field: "preset.id")
        name = try AidenBotWire.requiredString(values, forKey: .name, maxLength: AidenBotWire.maxNameLength)
        subtitle = try AidenBotWire.requiredString(values, forKey: .subtitle, maxLength: AidenBotWire.maxPurposeLength)
        avatar = try AidenBotAvatarRecipe.decodeRequest(from: values.superDecoder(forKey: .avatar))
        suggestedConnections = try values.decode([AidenBotConnectionChip].self, forKey: .suggestedConnections)
        suggestedRoutine = try AidenBotWire.optional(
            AidenBotPresetRoutine.self, from: values, forKey: .suggestedRoutine)
        template = try AidenBotTemplateFields.decodeIfPresent(
            values, version: .version, instructions: .instructions, sample: .sample, existingBotId: .existingBotId
        )
        guard suggestedConnections.count <= AidenBotRoutineWire.maxSuggestedConnections else {
            throw AidenBotContractError.invalidField("suggestedConnections")
        }
    }

    func encode(to encoder: Encoder) throws {
        var values = encoder.container(keyedBy: CodingKeys.self)
        try values.encode(id, forKey: .id)
        try values.encode(name, forKey: .name)
        try values.encode(subtitle, forKey: .subtitle)
        try values.encode(avatar, forKey: .avatar)
        try values.encode(suggestedConnections, forKey: .suggestedConnections)
        try values.encodeIfPresent(suggestedRoutine, forKey: .suggestedRoutine)
        if let template {
            try values.encode(template.version, forKey: .version)
            try values.encode(template.instructions, forKey: .instructions)
            try values.encode(template.sample, forKey: .sample)
            try values.encodeIfPresent(template.existingBotId, forKey: .existingBotId)
        }
    }

    private enum CodingKeys: String, CodingKey {
        case id, name, subtitle, avatar, suggestedConnections, suggestedRoutine
        case version, instructions, sample, existingBotId
    }
}

struct AidenBotPresetList: Codable, Equatable, Sendable {
    let presets: [AidenBotPreset]

    init(from decoder: Decoder) throws {
        try AidenBotWire.requireOnlyKeys(decoder, allowed: ["presets"])
        let values = try decoder.container(keyedBy: CodingKeys.self)
        presets = try values.decode([AidenBotPreset].self, forKey: .presets)
        guard presets.count <= AidenBotRoutineWire.maxPresets,
            Set(presets.map(\.id)).count == presets.count
        else {
            throw AidenBotContractError.invalidField("presets")
        }
    }

    private enum CodingKeys: String, CodingKey { case presets }
}

struct AidenBotPresetCreateRequest: Codable, Equatable, Sendable {
    let presetId: String
    /// Revision 61 (`bot:templates`): the version the person saw. Another one
    /// is refused with `409 revision_conflict`; nil sends the older body.
    let version: Int?

    init(presetId: String, version: Int? = nil) throws {
        try AidenBotSessionWire.validatePluginID(presetId, field: "presetId")
        guard version.map({ $0 >= 1 }) ?? true else { throw AidenBotContractError.invalidField("version") }
        self.presetId = presetId
        self.version = version
    }

    init(from decoder: Decoder) throws {
        try AidenBotWire.requireOnlyKeys(decoder, allowed: ["presetId", "version"])
        let values = try decoder.container(keyedBy: CodingKeys.self)
        try self.init(
            presetId: try values.decode(String.self, forKey: .presetId),
            version: try AidenBotWire.optional(Int.self, from: values, forKey: .version)
        )
    }

    private enum CodingKeys: String, CodingKey { case presetId, version }
}

struct AidenBotPresetCreateResult: Codable, Equatable, Sendable {
    /// True only for the request that made the Bot.
    let created: Bool
    let bot: AidenBotSummary

    init(from decoder: Decoder) throws {
        try AidenBotWire.requireOnlyKeys(decoder, allowed: ["created", "bot"])
        let values = try decoder.container(keyedBy: CodingKeys.self)
        created = try values.decode(Bool.self, forKey: .created)
        bot = try values.decode(AidenBotSummary.self, forKey: .bot)
    }

    private enum CodingKeys: String, CodingKey { case created, bot }
}

// MARK: - Contract revision 27: proactivity (`bot-proactive-v1`)

enum AidenBotProactiveWire {
    static let maxRoutineIDLength = 160
    static let maxSuggestions = 8
    static let maxSuggestionPromptLength = 32_000
    static let maxNotifications = 100
    static let maxNotificationPreviewLength = 160
    static let maxRunIDLength = 160

    /// A proposal id is a lowercase UUID minted by the Mac.
    static func validateProposalID(_ value: String) throws {
        let scalars = Array(value.unicodeScalars)
        let dashes: Set<Int> = [8, 13, 18, 23]
        guard scalars.count == 36,
            scalars.enumerated().allSatisfy({ index, scalar in
                if dashes.contains(index) { return scalar == "-" }
                return (48...57).contains(scalar.value) || (97...102).contains(scalar.value)
            })
        else {
            throw AidenBotContractError.invalidField("proposalId")
        }
    }
}

enum AidenBotRoutineProposalDecision: String, Codable, Sendable {
    case accept, dismiss
}

/// `POST /bots/{botId}/routine-proposals/{proposalId}/respond` body.
struct AidenBotRoutineProposalRespondRequest: Codable, Equatable, Sendable {
    let decision: AidenBotRoutineProposalDecision

    init(decision: AidenBotRoutineProposalDecision) {
        self.decision = decision
    }

    init(from decoder: Decoder) throws {
        try AidenBotWire.requireOnlyKeys(decoder, allowed: ["decision"])
        let values = try decoder.container(keyedBy: CodingKeys.self)
        decision = try values.decode(AidenBotRoutineProposalDecision.self, forKey: .decision)
    }

    private enum CodingKeys: String, CodingKey { case decision }
}

/// The settled answer, the same on every repeat and from any device. An
/// accepted proposal, and only one, names the routine it created.
struct AidenBotRoutineProposalRespondResult: Codable, Equatable, Sendable {
    let status: AidenBotRoutineProposalStatus
    let routineId: String?

    init(status: AidenBotRoutineProposalStatus, routineId: String? = nil) throws {
        guard status != .pending, (routineId != nil) == (status == .accepted) else {
            throw AidenBotContractError.invalidCombination("routine proposal result")
        }
        if let routineId {
            try AidenBotWire.validateIdentifier(
                routineId,
                field: "routineId",
                maxLength: AidenBotProactiveWire.maxRoutineIDLength
            )
        }
        self.status = status
        self.routineId = routineId
    }

    init(from decoder: Decoder) throws {
        try AidenBotWire.requireOnlyKeys(decoder, allowed: ["status", "routineId"])
        let values = try decoder.container(keyedBy: CodingKeys.self)
        try self.init(
            status: try values.decode(AidenBotRoutineProposalStatus.self, forKey: .status),
            routineId: try AidenBotWire.optional(String.self, from: values, forKey: .routineId)
        )
    }

    private enum CodingKeys: String, CodingKey { case status, routineId }
}

/// A routine the Mac suggests for a Bot with no routines yet. Nothing is
/// created until the person saves it in the routine editor.
struct AidenBotRoutineSuggestion: Codable, Equatable, Identifiable, Sendable {
    let id: String
    let name: String
    let prompt: String
    let schedule: AidenBotRoutineSchedule
    /// The host's friendly schedule text; shown as-is.
    let label: String

    init(from decoder: Decoder) throws {
        try AidenBotWire.requireOnlyKeys(decoder, allowed: ["id", "name", "prompt", "schedule", "label"])
        let values = try decoder.container(keyedBy: CodingKeys.self)
        id = try values.decode(String.self, forKey: .id)
        try AidenBotSessionWire.validatePluginID(id, field: "suggestion.id")
        name = try AidenBotWire.requiredString(values, forKey: .name, maxLength: AidenBotRoutineWire.maxNameLength)
        prompt = try AidenBotWire.requiredString(
            values,
            forKey: .prompt,
            maxLength: AidenBotProactiveWire.maxSuggestionPromptLength
        )
        schedule = try values.decode(AidenBotRoutineSchedule.self, forKey: .schedule)
        label = try AidenBotWire.requiredString(values, forKey: .label, maxLength: AidenBotRoutineWire.maxLabelLength)
    }

    private enum CodingKeys: String, CodingKey { case id, name, prompt, schedule, label }
}

/// `GET /bots/{botId}/routine-suggestions`: empty once the Bot has any routine.
struct AidenBotRoutineSuggestionList: Codable, Equatable, Sendable {
    let suggestions: [AidenBotRoutineSuggestion]

    init(from decoder: Decoder) throws {
        try AidenBotWire.requireOnlyKeys(decoder, allowed: ["suggestions"])
        let values = try decoder.container(keyedBy: CodingKeys.self)
        suggestions = try values.decode([AidenBotRoutineSuggestion].self, forKey: .suggestions)
        guard suggestions.count <= AidenBotProactiveWire.maxSuggestions,
            Set(suggestions.map(\.id)).count == suggestions.count
        else {
            throw AidenBotContractError.invalidField("suggestions")
        }
    }

    private enum CodingKeys: String, CodingKey { case suggestions }
}

enum AidenBotRoutineNotificationStatus: String, Codable, Sendable {
    case succeeded, failed
}

/// What a phone-feed item is: a routine result (revision 27; `kind` absent) or,
/// since revision 42, one of the Bot's "Needs you" cards (`bot:issues`).
enum AidenBotNotificationKind: String, Codable, Sendable {
    case routine, issue, peer, message
}

/// One finished Bot routine run the person asked to be told about, or a Bot
/// issue card for a device holding `bot:issues`. An issue item's `routineName`
/// is the card's title and it carries no `routineId` or `status`.
struct AidenBotRoutineNotification: Codable, Equatable, Identifiable, Sendable {
    /// The routine run id; posted once as `aiden.bot-routine.<instanceId>.<id>`.
    let id: String
    let kind: AidenBotNotificationKind
    let botId: String
    let botName: String
    let routineId: String?
    let routineName: String
    let status: AidenBotRoutineNotificationStatus?
    let finishedAt: AidenRemoteTimestamp
    /// The start of the reply (redacted on the Mac), or a fixed failure line.
    let preview: String

    init(from decoder: Decoder) throws {
        try AidenBotWire.requireOnlyKeys(
            decoder,
            allowed: [
                "id", "kind", "botId", "botName", "routineId", "routineName", "status", "finishedAt", "preview",
            ])
        let values = try decoder.container(keyedBy: CodingKeys.self)
        id = try AidenBotWire.identifier(values, forKey: .id, maxLength: AidenBotProactiveWire.maxRunIDLength)
        kind = try AidenBotWire.optional(AidenBotNotificationKind.self, from: values, forKey: .kind) ?? .routine
        botId = try AidenBotWire.identifier(
            values, forKey: .botId, maxLength: AidenRemoteProtocol.maxBotIdentifierLength)
        botName = try AidenBotWire.requiredString(values, forKey: .botName, maxLength: AidenBotWire.maxNameLength)
        routineId = try AidenBotWire.optional(String.self, from: values, forKey: .routineId)
        if let routineId {
            try AidenBotWire.validateString(
                routineId,
                field: "routineId",
                maxLength: AidenBotProactiveWire.maxRoutineIDLength,
                allowEmpty: false
            )
        }
        routineName = try AidenBotWire.requiredString(
            values,
            forKey: .routineName,
            maxLength: AidenBotRoutineWire.maxNameLength
        )
        status = try AidenBotWire.optional(AidenBotRoutineNotificationStatus.self, from: values, forKey: .status)
        finishedAt = try values.decode(AidenRemoteTimestamp.self, forKey: .finishedAt)
        preview = try AidenBotWire.requiredString(
            values,
            forKey: .preview,
            maxLength: AidenBotProactiveWire.maxNotificationPreviewLength,
            allowEmpty: true
        )
        // A routine result says which routine ran and how it ended; an issue
        // card carries neither, and a routine result never says `issue`.
        switch kind {
        case .routine:
            guard routineId != nil, status != nil else {
                throw AidenBotContractError.invalidField("notification")
            }
        case .issue, .peer, .message:
            guard routineId == nil, status == nil else {
                throw AidenBotContractError.invalidField("notification")
            }
        }
    }

    private enum CodingKeys: String, CodingKey {
        case id, kind, botId, botName, routineId, routineName, status, finishedAt, preview
    }
}

/// `GET /bots/routine-notifications?since=`: newest first, at most 100.
/// `now` is the Mac's clock, passed back as the next `since`.
struct AidenBotRoutineNotificationFeed: Codable, Equatable, Sendable {
    let notifications: [AidenBotRoutineNotification]
    let now: AidenRemoteTimestamp

    init(from decoder: Decoder) throws {
        try AidenBotWire.requireOnlyKeys(decoder, allowed: ["notifications", "now"])
        let values = try decoder.container(keyedBy: CodingKeys.self)
        notifications = try values.decode([AidenBotRoutineNotification].self, forKey: .notifications)
        now = try values.decode(AidenRemoteTimestamp.self, forKey: .now)
        guard notifications.count <= AidenBotProactiveWire.maxNotifications,
            Set(notifications.map(\.id)).count == notifications.count
        else {
            throw AidenBotContractError.invalidField("notifications")
        }
    }

    private enum CodingKeys: String, CodingKey { case notifications, now }
}
