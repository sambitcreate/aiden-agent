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

    /// The step's place among the steps shown, for the count under it.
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
    static let intro = "Bots are always-on helpers that run on your computer. They remember what matters, follow routines, and ask before they act."
    static let nameTitle = "What should it be called?"
    static let namePrompt = "Name your Bot"
    static let nameFooter = "It asks what you want help with in its first message."
    static let computerTitle = "Where it lives"
    static let computerFooter = "It works on this computer, even while your phone is away."
    static let connectionsTitle = "What it can use"
    static let fullAccess = "It can use everything your computer allows. You can change this later in the Bot’s settings."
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

    /// One thing a Bot can use, by name.
    struct Usable: Identifiable, Equatable, Sendable {
        let id: String
        let title: String
    }

    /// What a new Bot made with Full Access can reach on that computer: every
    /// available connection, tool and skill, the files the computer shares, and
    /// the terminal when it has one. The recommended access a new Bot gets
    /// turns on exactly these.
    static func canUse(_ catalog: AidenBotCapabilityCatalog) -> [Usable] {
        func usable(_ options: [AidenBotCapabilityOption]) -> [Usable] {
            options.filter(\.available).map { Usable(id: $0.id, title: $0.label) }
        }
        var items = usable(catalog.connections) + usable(catalog.otherCapabilities)
        if catalog.fileScopes.contains(where: \.available) { items.append(Usable(id: "aiden-files", title: "Files")) }
        if catalog.shellAvailable { items.append(Usable(id: "aiden-terminal", title: "Terminal")) }
        return catalog.skillsEnabled ? items + usable(catalog.skills) : items
    }
}
