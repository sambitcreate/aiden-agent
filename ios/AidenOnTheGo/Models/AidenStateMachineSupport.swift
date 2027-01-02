import Foundation
import os

// MARK: - Refused events

/// Where a machine records an event its state doesn't allow. The event is
/// ignored either way: a late callback is normal, so this never traps. Kept
/// only in DEBUG, for tests to assert on. An event whose token is no longer
/// current is not recorded.
enum AidenMachineTrace {
    /// Case names only. A payload can hold what the person typed.
    struct Refusal: Equatable, Sendable {
        let machine: String
        let state: String
        let event: String
    }

    static func refused<State, Event>(
        _ event: @autoclosure () -> Event,
        in state: @autoclosure () -> State,
        by machine: Any.Type
    ) {
        #if DEBUG
        let refusal = Refusal(
            machine: String(describing: machine),
            state: caseName(state()),
            event: caseName(event())
        )
        refusals.withLock { kept in
            if kept.count == limit { kept.removeFirst() }
            kept.append(refusal)
        }
        #endif
    }

    #if DEBUG
    static let limit = 200
    private static let refusals = OSAllocatedUnfairLock<[Refusal]>(initialState: [])

    /// What `machine` has refused since this was last called for it.
    static func take(from machine: Any.Type) -> [Refusal] {
        let name = String(describing: machine)
        return refusals.withLock { kept in
            let taken = kept.filter { $0.machine == name }
            kept.removeAll { $0.machine == name }
            return taken
        }
    }

    private static func caseName(_ value: Any) -> String {
        let mirror = Mirror(reflecting: value)
        guard mirror.displayStyle == .enum else { return String(describing: type(of: value)) }
        return mirror.children.first?.label ?? String(describing: value)
    }
    #endif
}

// MARK: - Task slot

/// The one task a machine's owner runs for a job, held beside the machine
/// under the token the machine issued. A task that was replaced or cancelled
/// can't clear the one that followed it.
struct AidenTaskSlot<Token: Equatable & Sendable>: Sendable {
    private var held: (token: Token, task: Task<Void, Never>)?

    var token: Token? { held?.token }
    /// For joining the task, or cancelling it while something still waits on it.
    var task: Task<Void, Never>? { held?.task }
    var isRunning: Bool { held != nil }

    /// Cancels the task it holds and starts this one. An owner that keeps the
    /// first task instead checks `isRunning`.
    @discardableResult
    mutating func start(
        _ token: Token,
        _ operation: @escaping @MainActor @Sendable () async -> Void
    ) -> Task<Void, Never> {
        held?.task.cancel()
        let task = Task { @MainActor in await operation() }
        held = (token, task)
        return task
    }

    /// Called by the task as it ends. False when another one has the slot.
    @discardableResult
    mutating func finish(_ token: Token) -> Bool {
        guard held?.token == token else { return false }
        held = nil
        return true
    }

    /// Cancels and lets go of the task, returning it for a caller that joins it.
    @discardableResult
    mutating func cancel() -> Task<Void, Never>? {
        let task = held?.task
        task?.cancel()
        held = nil
        return task
    }
}

// MARK: - Plain loads

/// One value read from the Mac. The newest read wins, and what was last loaded
/// stays through a reload and a failure.
struct AidenReadPhase<Value: Sendable>: Sendable {
    /// What shows once no read is out.
    enum Settled: Sendable {
        case idle
        case loaded(Value)
        case failed(String, last: Value?)
    }

    enum State: Sendable {
        case settled(Settled)
        case loading(UUID, over: Settled)
    }

    private(set) var state: State = .settled(.idle)

    var isLoading: Bool {
        if case .loading = state { return true }
        return false
    }

    var value: Value? {
        switch settled {
        case .idle: nil
        case .loaded(let value): value
        case .failed(_, let last): last
        }
    }

    /// The last read's failure. It stays while a reload is out; a view that
    /// shouldn't show both checks `isLoading`.
    var failure: String? {
        if case .failed(let message, _) = settled { return message }
        return nil
    }

    private var settled: Settled {
        switch state {
        case .settled(let settled), .loading(_, let settled): settled
        }
    }

    func isCurrent(_ token: UUID) -> Bool {
        if case .loading(token, _) = state { return true }
        return false
    }

    /// Starts a read, replacing any that is out.
    mutating func begin() -> UUID {
        let token = UUID()
        state = .loading(token, over: settled)
        return token
    }

    @discardableResult
    mutating func finish(_ token: UUID, _ value: Value) -> Bool {
        guard isCurrent(token) else { return false }
        state = .settled(.loaded(value))
        return true
    }

    @discardableResult
    mutating func fail(_ token: UUID, _ message: String) -> Bool {
        guard isCurrent(token) else { return false }
        state = .settled(.failed(message, last: value))
        return true
    }

    /// A cancelled read is not a failure: what showed before it stands.
    @discardableResult
    mutating func cancel(_ token: UUID) -> Bool {
        guard isCurrent(token) else { return false }
        void()
        return true
    }

    /// Drops any read that is out, for a write its answer may predate.
    mutating func void() {
        state = .settled(settled)
    }

    /// Takes a value from elsewhere: a saved copy, or a write's answer. A read
    /// that is out stays out; `void()` first when it may be older than this.
    mutating func adopt(_ value: Value) {
        switch state {
        case .settled: state = .settled(.loaded(value))
        case .loading(let token, _): state = .loading(token, over: .loaded(value))
        }
    }

    /// Back to never asked, with any read dropped.
    mutating func clear() {
        state = .settled(.idle)
    }
}

extension AidenReadPhase.Settled: Equatable where Value: Equatable {}
extension AidenReadPhase.State: Equatable where Value: Equatable {}
extension AidenReadPhase: Equatable where Value: Equatable {}

// MARK: - Keyed requests

/// Whether each key has been asked for and how that ended, for answers that
/// are kept somewhere else. A key that isn't in `phases` hasn't been asked.
struct AidenKeyedRequest<Key: Hashable & Sendable>: Equatable, Sendable {
    typealias Token = UInt64

    enum Phase: Equatable, Sendable {
        case asking(Token)
        /// An answer stands while it is asked for again.
        case answered(refreshing: Token?)
        case failed
        /// The computer doesn't serve it, so it isn't asked again unprompted.
        case unsupported
    }

    enum Outcome: Equatable, Sendable {
        case answered, failed, unsupported, cancelled
    }

    private(set) var phases: [Key: Phase] = [:]
    private var lastToken: Token = 0

    /// Whether a load that isn't a refresh should ask. A key still being asked
    /// is due: the new request takes over from the old one.
    func isDue(_ key: Key) -> Bool {
        switch phases[key] {
        case nil, .asking, .failed: true
        case .answered, .unsupported: false
        }
    }

    func isCurrent(_ key: Key, _ token: Token) -> Bool {
        switch phases[key] {
        case .asking(token), .answered(refreshing: token): true
        case nil, .asking, .answered, .failed, .unsupported: false
        }
    }

    mutating func begin(_ key: Key) -> Token {
        lastToken += 1
        if case .answered = phases[key] {
            phases[key] = .answered(refreshing: lastToken)
        } else {
            phases[key] = .asking(lastToken)
        }
        return lastToken
    }

    /// False when a newer request has the key, or it was forgotten.
    @discardableResult
    mutating func settle(_ key: Key, _ token: Token, _ outcome: Outcome) -> Bool {
        guard isCurrent(key, token) else { return false }
        switch outcome {
        case .answered: phases[key] = .answered(refreshing: nil)
        case .failed: phases[key] = .failed
        case .unsupported: phases[key] = .unsupported
        case .cancelled:
            if case .answered = phases[key] {
                phases[key] = .answered(refreshing: nil)
            } else {
                phases[key] = nil
            }
        }
        return true
    }

    /// Back to not asked, dropping any answer on its way.
    mutating func forget(where matches: (Key) -> Bool) {
        phases = phases.filter { !matches($0.key) }
    }
}

/// Values read by reference, one read at a time for each, up to `limit` of
/// them. A reference stays tracked without a value, so a reconnect reads it
/// again.
struct AidenKeyedReadCache<Ref: Identifiable & Equatable & Sendable, Value: Equatable & Sendable>: Equatable, Sendable
where Ref.ID: Sendable {
    typealias Token = UInt64

    private struct Entry: Equatable, Sendable {
        var ref: Ref
        var value: Value?
        var reading: Token?
    }

    let limit: Int
    /// Changes when every read that was out is dropped, which also ends an
    /// older pass over `refs`.
    private(set) var pass = 0
    private var entries: [Ref.ID: Entry] = [:]
    private var lastToken: Token = 0

    init(limit: Int) {
        self.limit = limit
    }

    var refs: [Ref] { entries.values.map(\.ref) }
    var values: [Ref.ID: Value] { entries.compactMapValues(\.value) }

    func isTracking(_ ref: Ref) -> Bool { entries[ref.id]?.ref == ref }

    func isCurrent(_ ref: Ref, _ token: Token) -> Bool {
        guard let entry = entries[ref.id] else { return false }
        return entry.ref == ref && entry.reading == token
    }

    /// Tracks `ref` and starts its read, replacing the one that is out. Nil
    /// when the cache is full. Beginning and finishing in one step records a
    /// value learned another way and drops the read it overtook.
    mutating func begin(_ ref: Ref) -> Token? {
        guard entries[ref.id] != nil || entries.count < limit else { return nil }
        lastToken += 1
        entries[ref.id] = Entry(ref: ref, value: entries[ref.id]?.value, reading: lastToken)
        return lastToken
    }

    @discardableResult
    mutating func finish(_ ref: Ref, _ token: Token, _ value: Value) -> Bool {
        guard isCurrent(ref, token) else { return false }
        entries[ref.id] = Entry(ref: ref, value: value, reading: nil)
        return true
    }

    /// The value goes with a failed read: it can no longer be vouched for.
    @discardableResult
    mutating func fail(_ ref: Ref, _ token: Token) -> Bool {
        guard isCurrent(ref, token) else { return false }
        entries[ref.id] = Entry(ref: ref, value: nil, reading: nil)
        return true
    }

    /// Starts reading everything again, keeping the values until then.
    mutating func beginPass() -> Int {
        pass += 1
        for id in entries.keys { entries[id]?.reading = nil }
        return pass
    }

    mutating func clearValues() {
        _ = beginPass()
        for id in entries.keys { entries[id]?.value = nil }
    }

    mutating func remove(_ ref: Ref) {
        entries[ref.id] = nil
    }
}

// MARK: - Optimistic edits

/// A change that shows before the Mac has it. It is laid over whatever the Mac
/// last confirmed, so applying it to a value that already has it changes nothing.
protocol AidenPendingEdit: Equatable, Sendable {
    associatedtype Value: Equatable & Sendable
    func applied(to value: Value) -> Value
}

/// What the Mac last confirmed, with the edits it hasn't answered on top. No
/// copy from before an edit is kept: taking one edit out leaves the others.
struct AidenPendingEdits<Edit: AidenPendingEdit>: Equatable, Sendable {
    typealias ID = Int

    struct Pending: Equatable, Sendable, Identifiable {
        let id: ID
        let edit: Edit
    }

    /// Which answers a read could have seen.
    struct ReadMark: Equatable, Sendable {
        fileprivate let answered: Int
    }

    private(set) var confirmed: Edit.Value?
    private(set) var pending: [Pending] = []
    private var lastID: ID = 0
    /// The newest edit whose answer has been taken.
    private var newestAnswer: ID = 0
    private var answered = 0

    var shown: Edit.Value? {
        confirmed.map { pending.reduce($0) { value, next in next.edit.applied(to: value) } }
    }

    mutating func enqueue(_ edit: Edit) -> ID {
        lastID += 1
        pending.append(Pending(id: lastID, edit: edit))
        return lastID
    }

    /// Takes the edit out with the Mac's answer to it. False when the answer
    /// wasn't used, because a later edit was answered first or this one isn't
    /// pending; the Mac should then be read again.
    @discardableResult
    mutating func succeed(_ id: ID, with value: Edit.Value) -> Bool {
        guard take(id) else { return false }
        answered += 1
        guard id > newestAnswer else { return false }
        newestAnswer = id
        confirmed = value
        return true
    }

    @discardableResult
    mutating func fail(_ id: ID) -> Bool {
        take(id)
    }

    /// Taken before a read goes out, and given back with its answer.
    var readMark: ReadMark { ReadMark(answered: answered) }

    /// A read's answer. Not used when an edit was answered after it went out.
    @discardableResult
    mutating func adopt(_ value: Edit.Value, readAt mark: ReadMark) -> Bool {
        guard mark == readMark else { return false }
        confirmed = value
        return true
    }

    private mutating func take(_ id: ID) -> Bool {
        guard let index = pending.firstIndex(where: { $0.id == id }) else { return false }
        pending.remove(at: index)
        return true
    }
}
