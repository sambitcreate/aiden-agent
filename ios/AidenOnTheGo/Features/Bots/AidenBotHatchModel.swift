import Foundation

/// One card of Meet your Bot: the look first, then its name, the computer it
/// lives on (only when there is a choice), and what it can use.
enum AidenBotHatchStep: CaseIterable, Equatable, Sendable {
    case look
    case name
    case computer
    case connections
}

/// Where Meet your Bot is and where Continue and Back take it. The steps are
/// worked out each time from whether there is a computer to choose, so a
/// second machine pairing (or going away) mid-flow never strands the page on
/// a step that no longer exists.
struct AidenBotHatchFlow: Equatable, Sendable {
    private(set) var step: AidenBotHatchStep = .look

    static func steps(showsComputer: Bool) -> [AidenBotHatchStep] {
        AidenBotHatchStep.allCases.filter { $0 != .computer || showsComputer }
    }

    /// The step's place among the steps shown, for the page dots.
    func position(showsComputer: Bool) -> (index: Int, count: Int) {
        let steps = Self.steps(showsComputer: showsComputer)
        return (steps.firstIndex(of: resolved(in: steps)) ?? 0, steps.count)
    }

    func isLast(showsComputer: Bool) -> Bool {
        resolved(in: Self.steps(showsComputer: showsComputer)) == .connections
    }

    func isFirst(showsComputer: Bool) -> Bool {
        resolved(in: Self.steps(showsComputer: showsComputer)) == .look
    }

    /// Whether Continue (or Create, on the last card) may be pressed.
    /// `nameIsValid` is the name the Mac would accept; `machineCanStart` is
    /// the picked computer able to make Bots right now.
    func canContinue(showsComputer: Bool, nameIsValid: Bool, machineCanStart: Bool) -> Bool {
        switch resolved(in: Self.steps(showsComputer: showsComputer)) {
        case .look: true
        case .name: nameIsValid
        case .computer: machineCanStart
        case .connections: nameIsValid && machineCanStart
        }
    }

    /// Moves to the next card. False on the last one.
    @discardableResult
    mutating func advance(showsComputer: Bool) -> Bool {
        let steps = Self.steps(showsComputer: showsComputer)
        let current = resolved(in: steps)
        guard let index = steps.firstIndex(of: current), index + 1 < steps.count else {
            step = current
            return false
        }
        step = steps[index + 1]
        return true
    }

    /// Moves to the card before. False on the first one.
    @discardableResult
    mutating func back(showsComputer: Bool) -> Bool {
        let steps = Self.steps(showsComputer: showsComputer)
        let current = resolved(in: steps)
        guard let index = steps.firstIndex(of: current), index > 0 else {
            step = current
            return false
        }
        step = steps[index - 1]
        return true
    }

    /// The computer card vanishing while it shows moves the page on to the
    /// card after it, which is where Continue would have gone.
    private func resolved(in steps: [AidenBotHatchStep]) -> AidenBotHatchStep {
        steps.contains(step) ? step : .connections
    }
}

/// What Meet your Bot says and shows.
enum AidenBotHatchCopy {
    static let bubble = "What can I take off your plate?"
    static let intro =
        "Bots are always-on helpers that run on your computer. They remember what matters, follow routines, and ask before they act."
    static let namePrompt = "Name your Bot"
    static let nameFooter = "It asks what you want help with in its first message."
    static let computerTitle = "Where it lives"
    static let computerFooter = "It works on this computer, even while your phone is away."
    static let connectionsTitle = "What it can use"
    static let fullAccess =
        "It can use everything your computer allows. You can change this later in the Bot’s settings."
    static let needsModel = "It needs an AI model before it can reply. Choose one on your computer."
    static let connectLater = "To connect more, like Gmail or Slack, ask it in chat."
    static let nothingYet = "Nothing is connected on this computer yet. Ask it in chat to connect something."

    /// "Meet your Bot" until it has a name, then "Meet Meal Planner".
    static func title(name: String) -> String {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? "Meet your Bot" : "Meet \(trimmed)"
    }

    /// The name the Mac would take for a new Bot.
    static func isValidName(_ name: String) -> Bool {
        (try? AidenBotCreateRequest(
            name: name.trimmingCharacters(in: .whitespacesAndNewlines),
            purpose: "",
            instructions: AidenBotEditorDraft.seededInstructions(helpWith: ""),
            avatar: .recipe(AidenBotEditorDraft.defaultAvatar),
            access: nil
        )) != nil
    }

    /// What a new Bot made with Full Access can reach on that computer, as the
    /// "Can use" card shows it: every available connection, tool and skill,
    /// the files the computer shares, and the terminal when it has one. The
    /// recommended access a new Bot gets turns on exactly these.
    static func canUseItems(_ catalog: AidenBotCapabilityCatalog) -> [AidenBotCapabilityItem] {
        var items: [AidenBotCapabilityItem] = []
        for option in catalog.connections where option.available {
            items.append(
                AidenBotCapabilityItem(
                    id: option.id, symbol: symbol(for: option, fallback: "link"), title: option.label, access: .allowed)
            )
        }
        for option in catalog.otherCapabilities where option.available {
            items.append(
                AidenBotCapabilityItem(
                    id: option.id, symbol: symbol(for: option, fallback: "sparkles"), title: option.label,
                    access: .allowed))
        }
        if catalog.fileScopes.contains(where: \.available) {
            items.append(AidenBotCapabilityItem(id: "aiden-files", symbol: "folder", title: "Files", access: .allowed))
        }
        if catalog.shellAvailable {
            items.append(
                AidenBotCapabilityItem(id: "aiden-terminal", symbol: "terminal", title: "Terminal", access: .allowed))
        }
        if catalog.skillsEnabled {
            for option in catalog.skills where option.available {
                items.append(
                    AidenBotCapabilityItem(
                        id: option.id, symbol: symbol(for: option, fallback: "puzzlepiece.extension"),
                        title: option.label, access: .allowed))
            }
        }
        return items
    }

    /// A familiar symbol for the common connections; anything else gets its kind's.
    private static func symbol(for option: AidenBotCapabilityOption, fallback: String) -> String {
        let key = "\(option.id) \(option.label)".lowercased()
        if key.contains("mail") { return "envelope" }
        if key.contains("calendar") { return "calendar" }
        if key.contains("web") || key.contains("search") || key.contains("browser") { return "globe" }
        if key.contains("note") { return "note.text" }
        if key.contains("contact") { return "person.crop.circle" }
        return fallback
    }
}
