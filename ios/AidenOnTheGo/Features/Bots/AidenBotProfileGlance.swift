import os
import SwiftUI

/// What a Bot profile shows at a glance, worked out from what the Mac sent:
/// the state under the name, the quick actions, and each routine's symbol.
/// Pure, so it can be tested without a Mac or a view.
enum AidenBotProfileGlance {
    /// One of the profile's one-tap buttons.
    enum Action: String, Equatable, Sendable {
        case chat, voice, pause, resume

        var title: LocalizedStringKey {
            switch self {
            case .chat: "Chat"
            case .voice: "Voice"
            case .pause: "Pause"
            case .resume: "Resume"
            }
        }

        var symbol: String {
            switch self {
            case .chat: "bubble.left"
            case .voice: "waveform"
            case .pause: "pause"
            case .resume: "play"
            }
        }
    }

    // MARK: Header

    /// What the Bot is doing when that is worth a word ("Paused", "Working"),
    /// then when it was last active. `lastActive` is nil until the Mac reports
    /// it, and then the part is left out rather than guessed.
    static func stateLine(
        sessionState: AidenBotSessionStateKind?,
        paused: Bool,
        lastActive: Date?,
        now: Date,
        locale: Locale = .current
    ) -> String? {
        let word = statusWord(sessionState: sessionState, paused: paused)
        // A Bot at work is active now; a time would only repeat that.
        guard let lastActive, word != workingWord else { return word }
        let ago = relativeFormatters.withLock { cache -> String in
            let key = locale.identifier
            let formatter: RelativeDateTimeFormatter
            if let existing = cache[key] {
                formatter = existing
            } else {
                let created = RelativeDateTimeFormatter()
                created.locale = locale
                created.unitsStyle = .abbreviated
                created.dateTimeStyle = .numeric
                created.formattingContext = .middleOfSentence
                cache[key] = created
                formatter = created
            }
            return formatter.localizedString(for: min(lastActive, now), relativeTo: now)
        }
        guard let word else { return String(localized: "Active \(ago)") }
        return String(localized: "\(word) · active \(ago)")
    }

    private static let relativeFormatters = OSAllocatedUnfairLock<[String: RelativeDateTimeFormatter]>(initialState: [:])

    private static let workingWord = String(localized: "Working")

    /// The newest time the chat itself saw the Bot at work: a message either
    /// way, a turn that failed, or a memory save. The Bot list's "last active"
    /// is only as new as the list, so a profile opened from the chat takes the
    /// later of the two.
    static func lastActivity(in entries: [AidenBotSessionEntry]) -> Date? {
        entries.compactMap { entry -> Date? in
            switch entry {
            case let .message(message): message.createdAt?.date
            case let .failedTurn(turn): turn.createdAt?.date
            case let .memoryUpdate(_, createdAt, _): createdAt?.date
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
}
