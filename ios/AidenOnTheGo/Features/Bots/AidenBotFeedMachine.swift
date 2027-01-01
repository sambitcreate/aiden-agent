import Foundation

/// The Bot chat's live feed: one connection at a time, and the wait before the
/// next. What outlasts a connection is kept beside the state.
struct AidenBotFeedMachine: Equatable, Sendable {
    /// Names a connection, and the wait after it.
    typealias Token = UInt64
    typealias Instant = ContinuousClock.Instant

    enum State: Equatable, Sendable {
        case stopped
        /// The next connection opens at once.
        case due
        /// Ending, it closes for another to open at once.
        case open(Token, isEnding: Bool)
        case waiting(Token)
    }

    enum Event: Equatable, Sendable {
        /// Someone listens, in place of whoever did.
        case started(listener: UUID)
        case stopped(listener: UUID)
        case connectionDue(listener: UUID, hasSession: Bool)
        case firstFrameLate(Token, hasSession: Bool)
        case frame(Token)
        case failed(Token, mayReadSession: Bool)
        /// The connection is over, and so is what its failure asked for.
        case ended(Token, at: Instant)
        case waited(Token)
        /// The app is back in front, or the network changed.
        case woken(at: Instant, grace: Duration)
        /// A connection that waits for the network neither fails nor ends.
        case graceEnded(Token)
        /// What the Mac sends on a new feed differs now.
        case reopened
    }

    enum Effect: Equatable, Sendable {
        /// Resuming, the Mac sends only what came after the last frame.
        case connect(Token, resumes: Bool)
        case watchForFirstFrame(Token)
        /// The connection's first frame came: what waited for the Mac can go.
        case reached
        case endConnection
        case readSession
        case wait(Token, seconds: Double)
        case cancelWait
        case endGrace(Token, after: Duration)
    }

    private struct Grace: Equatable, Sendable {
        let token: Token
        let until: Instant
    }

    /// Wakes this close together are one, until the new connection has a frame.
    static let wakeGap: Duration = .milliseconds(500)

    private(set) var state: State = .stopped
    /// The chat says "Reconnecting to your computer" from a dropped connection
    /// to the next one's first frame.
    private(set) var isDown = false
    private var listener: UUID?
    /// Attempts that failed since the last frame.
    private var failures = 0
    /// Whether a frame came since the connection opened or the last wake.
    private var hasFrame = false
    /// `GET /session` stands in for a first frame once in an outage.
    private var hasReadSession = false
    private var lastWake: Instant?
    /// After a wake, the chat says nothing of its connection until then.
    private var grace: Grace?
    /// Connections before this one may still deliver what the old grants
    /// allowed, so none resumes until it has had a frame.
    private var resumesAfter: Token?
    private var lastToken: Token = 0

    func isOpen(_ token: Token) -> Bool {
        if case .open(token, _) = state { return true }
        return false
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (event, state) {
        case (.started(let next), _):
            let effects = leave()
            listener = next
            failures = 0
            hasReadSession = false
            state = .due
            return effects
        case (.stopped(let leaving), _):
            guard leaving == listener else { return [] }
            let effects = leave()
            listener = nil
            state = .stopped
            return effects

        case (.connectionDue(let asking, _), _) where asking != listener:
            return []
        case (.connectionDue(_, let hasSession), .due):
            lastToken += 1
            state = .open(lastToken, isEnding: false)
            hasFrame = false
            let connect = Effect.connect(lastToken, resumes: hasSession && resumesAfter == nil)
            return hasSession || hasReadSession ? [connect] : [.watchForFirstFrame(lastToken), connect]
        case (.connectionDue, .stopped), (.connectionDue, .open), (.connectionDue, .waiting):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []

        case (.firstFrameLate(let token, let hasSession), .open(let current, _)):
            guard token == current, !hasFrame, !hasSession, !hasReadSession else { return [] }
            hasReadSession = true
            return [.readSession]
        case (.frame(let token), .open(let current, let isEnding)):
            guard token == current else { return [] }
            if let resumesAfter, token >= resumesAfter { self.resumesAfter = nil }
            hasReadSession = false
            failures = 0
            // One left over from a connection that is ending says nothing of the next.
            if isEnding { return [] }
            let isFirst = !hasFrame
            hasFrame = true
            isDown = false
            grace = nil
            return isFirst ? [.reached] : []
        case (.failed(let token, let mayReadSession), .open(let current, _)):
            guard token == current else { return [] }
            failures += 1
            guard mayReadSession, !hasReadSession else { return [] }
            hasReadSession = true
            return [.readSession]
        case (.ended(let token, let now), .open(let current, let isEnding)):
            guard token == current else { return [] }
            if isEnding {
                failures = 0
                state = .due
                return []
            }
            let isInGrace = grace.map { now < $0.until } ?? false
            if failures > 0, !isInGrace { isDown = true }
            state = .waiting(token)
            return [.wait(token, seconds: delay(isInGrace: isInGrace))]
        case (.waited(let token), .waiting(let current)):
            if token == current { state = .due }
            return []
        case (.firstFrameLate, .stopped), (.firstFrameLate, .due), (.firstFrameLate, .waiting),
             (.frame, .stopped), (.frame, .due), (.frame, .waiting),
             (.failed, .stopped), (.failed, .due), (.failed, .waiting),
             (.ended, .stopped), (.ended, .due), (.ended, .waiting),
             (.waited, .stopped), (.waited, .due), (.waited, .open):
            return []

        case (.woken(let now, let duration), _):
            if let lastWake, !hasFrame, now < lastWake.advanced(by: Self.wakeGap) { return [] }
            lastWake = now
            hasFrame = false
            lastToken += 1
            grace = Grace(token: lastToken, until: now.advanced(by: duration))
            isDown = false
            return openAgain() + [.endGrace(lastToken, after: duration)]
        case (.graceEnded(let token), _):
            guard grace?.token == token else { return [] }
            grace = nil
            // With nobody listening there is no connection to speak of.
            if state != .stopped { isDown = true }
            return []
        case (.reopened, _):
            resumesAfter = lastToken + 1
            // Between connections nothing has to end: the next one opens with the grants held then.
            if case .open = state { return openAgain() }
            return []
        }
    }

    /// A clean close reconnects at once, so it doesn't flash the word.
    private func delay(isInGrace: Bool) -> Double {
        if failures == 0 { return 0.2 }
        if isInGrace { return 0.25 }
        return min(30, 0.5 * pow(2, Double(min(failures, 6))))
    }

    private mutating func openAgain() -> [Effect] {
        switch state {
        case .open(let token, _):
            state = .open(token, isEnding: true)
            return [.endConnection]
        case .waiting:
            state = .due
            return [.cancelWait]
        case .stopped, .due:
            return []
        }
    }

    private func leave() -> [Effect] {
        switch state {
        case .open: [.endConnection]
        case .waiting: [.cancelWait]
        case .stopped, .due: []
        }
    }
}
