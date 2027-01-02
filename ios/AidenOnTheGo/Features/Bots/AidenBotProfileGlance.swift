import Foundation

/// What a Bot profile shows at a glance, worked out from what the Mac sent:
/// the line under the name, the quick actions, the memory chips, what the
/// Bot can use, and each routine's symbol. Pure, so it can be tested
/// without a Mac or a view.
enum AidenBotProfileGlance {
    /// One of the profile's one-tap tiles.
    enum Action: String, Equatable, Sendable {
        case chat, voice, pause, resume

        var symbol: String {
            switch self {
            case .chat: "bubble.left"
            case .voice: "waveform"
            case .pause: "hand.raised"
            case .resume: "play.circle"
            }
        }
    }

    // MARK: Header

    /// "Runs on Studio Mac", led by what the Bot is doing when that is worth a
    /// word ("Paused", "Working") and followed by when it was last active.
    /// `lastActive` is nil until the Mac reports it, and then the part is left
    /// out rather than guessed.
    static func headerLine(
        machineName: String?,
        sessionState: AidenBotSessionStateKind?,
        paused: Bool,
        lastActive: Date?,
        now: Date,
        locale: Locale = .current
    ) -> String? {
        var parts: [String] = []
        if let status = statusWord(sessionState: sessionState, paused: paused) {
            parts.append(status)
        }
        if let machineName = machineName?.trimmingCharacters(in: .whitespacesAndNewlines), !machineName.isEmpty {
            parts.append(String(localized: "Runs on \(machineName)"))
        }
        // A Bot at work is active now; a time would only repeat that.
        if let lastActive, statusWord(sessionState: sessionState, paused: paused) != workingWord {
            let formatter = RelativeDateTimeFormatter()
            formatter.locale = locale
            formatter.unitsStyle = .abbreviated
            formatter.dateTimeStyle = .numeric
            formatter.formattingContext = .middleOfSentence
            let ago = formatter.localizedString(for: min(lastActive, now), relativeTo: now)
            parts.append(String(localized: "active \(ago)"))
        }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }

    private static let workingWord = String(localized: "Working")

    /// The newest time the chat itself saw the Bot at work: a message either
    /// way, a turn that failed, or a memory save. The Bot list's "last active"
    /// is only as new as the list, so a profile opened from the chat takes the
    /// later of the two.
    static func lastActivity(in entries: [AidenBotSessionEntry]) -> Date? {
        entries.compactMap { entry -> Date? in
            switch entry {
            case .message(let message): message.createdAt?.date
            case .failedTurn(let turn): turn.createdAt?.date
            case .memoryUpdate(_, let createdAt, _): createdAt?.date
            default: nil
            }
        }.max()
    }

    /// When the header says the Bot was last active after a pull to refresh:
    /// the fresh Bot list's time for this Bot when it is newer than what the
    /// page already shows. A list that leaves the Bot out, or has no time for
    /// it, keeps the shown time.
    static func lastActive(shown: AidenBotSummary, refreshed: AidenBotList) -> Date? {
        let listed = refreshed.bots.first { $0.id == shown.id }
        return shown.lastActive(atLeast: listed?.lastActiveAt).lastActiveAt
    }

    private static func statusWord(sessionState: AidenBotSessionStateKind?, paused: Bool) -> String? {
        if paused || sessionState == .paused { return String(localized: "Paused") }
        switch sessionState {
        case .running: return workingWord
        case .needsModel: return String(localized: "Needs a model")
        case .unavailable: return String(localized: "Unavailable")
        case .idle, .interrupted, .paused, nil: return nil
        }
    }

    // MARK: Actions

    /// Chat always; Voice when the page can start dictation in the Bot's chat;
    /// Pause or Resume when the Mac takes it.
    static func actions(offersVoice: Bool, canPause: Bool, paused: Bool) -> [Action] {
        var actions: [Action] = [.chat]
        if offersVoice { actions.append(.voice) }
        if canPause { actions.append(paused ? .resume : .pause) }
        return actions
    }

    // MARK: Memory

    /// The memory chips: what the Bot knows about the person first, then its
    /// own notes, at most `limit`, with how many more there are.
    static func memoryChips(_ memory: AidenBotMemory?, limit: Int = 3) -> (chips: [AidenBotMemoryEntry], more: Int) {
        guard let memory, memory.readable else { return ([], 0) }
        let all = (memory.user.entries + memory.memory.entries)
            .filter { !$0.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
        let shown = Array(all.prefix(max(limit, 0)))
        return (shown, all.count - shown.count)
    }

    /// What the memory card's row says beside its chips.
    enum MemoryStatus: Equatable, Sendable {
        /// Not read yet, or the read failed; the row just opens the memory.
        case unknown
        /// The Mac has memory for this Bot but couldn't read it, which is not
        /// the same as having nothing.
        case unreadable
        /// Read, and nothing is in it.
        case empty
        /// Read, with chips shown and `more` beyond them.
        case remembers(more: Int)
    }

    static func memoryStatus(_ memory: AidenBotMemory?, limit: Int = 3) -> MemoryStatus {
        guard let memory else { return .unknown }
        guard memory.readable else { return .unreadable }
        let glance = memoryChips(memory, limit: limit)
        return glance.chips.isEmpty ? .empty : .remembers(more: glance.more)
    }

    // MARK: Can use

    /// What the Bot may reach, by name, from its access and the Mac's catalog.
    /// Full access lists everything the Mac offers; custom access only what
    /// was chosen. Whether each one asks first comes from the Mac's approval
    /// rules, which this page doesn't read, so items carry no access and the
    /// card shows names alone rather than claim "Allowed".
    static func canUseItems(access: AidenBotAccessView, catalog: AidenBotCapabilityCatalog) -> [AidenBotCapabilityItem]
    {
        let custom = access.accessMode == .custom ? access.custom : nil
        if access.accessMode == .custom, custom == nil { return [] }
        func chosen(_ id: String, in ids: [String]?) -> Bool { ids.map { $0.contains(id) } ?? true }

        var items: [AidenBotCapabilityItem] = []
        for option in catalog.connections where option.available && chosen(option.id, in: custom?.connectionIds) {
            items.append(item(id: option.id, label: option.label))
        }
        for option in catalog.otherCapabilities
        where option.available && chosen(option.id, in: custom?.otherCapabilityIds) {
            items.append(item(id: option.id, label: option.label))
        }
        if catalog.skillsEnabled {
            for option in catalog.skills where option.available && chosen(option.id, in: custom?.skillIds) {
                items.append(item(id: option.id, label: option.label))
            }
        }
        if catalog.shellAvailable, custom?.shellEnabled ?? true {
            items.append(
                AidenBotCapabilityItem(id: "shell", symbol: "terminal", title: String(localized: "Shell"), access: nil))
        }
        for scope in catalog.fileScopes where scope.available && chosen(scope.id, in: custom?.fileScopeIds) {
            items.append(
                AidenBotCapabilityItem(
                    id: scope.id, symbol: fileScopeSymbol(scope.kind), title: scope.label, access: nil))
        }
        return items
    }

    private static func item(id: String, label: String) -> AidenBotCapabilityItem {
        AidenBotCapabilityItem(id: id, symbol: symbol(forLabel: label, id: id), title: label, access: nil)
    }

    /// A symbol for a connection, skill or capability, from the words in its
    /// name; anything unknown gets a plain extension piece.
    static func symbol(forLabel label: String, id: String) -> String {
        let words = "\(label) \(id)".lowercased()
        let known: [(String, String)] = [
            ("reminder", "checklist"), ("calendar", "calendar"), ("mail", "envelope"), ("email", "envelope"),
            ("message", "message"), ("note", "note.text"), ("contact", "person.crop.circle"),
            ("photo", "photo"), ("music", "music.note"), ("map", "map"), ("web", "globe"), ("browser", "globe"),
            ("github", "chevron.left.forwardslash.chevron.right"), ("slack", "number"), ("drive", "externaldrive"),
        ]
        return known.first { words.contains($0.0) }?.1 ?? "puzzlepiece.extension"
    }

    private static func fileScopeSymbol(_ kind: AidenBotFileScopeKind) -> String {
        switch kind {
        case .fullMac: "desktopcomputer"
        case .botHome: "folder"
        case .approvedLocation: "folder.badge.person.crop"
        }
    }

    // MARK: Routines

    /// A routine row's symbol, from how often it runs.
    static func routineSymbol(_ schedule: AidenBotRoutineSchedule?) -> String {
        switch schedule {
        case .once: "calendar"
        case .daily(let time): isMorning(time) ? "sun.max" : "clock"
        case .weekdays: "briefcase"
        case .weekly: "calendar"
        case .monthly: "calendar.badge.clock"
        case nil: "clock"
        }
    }

    private static func isMorning(_ time: String) -> Bool {
        guard let hour = Int(time.prefix(while: { $0 != ":" })) else { return false }
        return (5..<12).contains(hour)
    }
}
