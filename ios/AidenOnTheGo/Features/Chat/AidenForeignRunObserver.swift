import Foundation

/// What the chat knows of a run it didn't start. The lookup's own task, the
/// recovery of a finished reply, and the foreground probe each run on their own
/// terms, so they stay beside this.
struct AidenForeignRunMachine: Equatable, Sendable {
    typealias Projection = AidenForeignRunProjection

    enum State: Equatable, Sendable {
        case idle
        case looking
        /// Found, but the events so far may be the replay of a finished run.
        case settling(Projection)
        case live(Projection)
    }

    enum Event: Equatable, Sendable {
        case lookupStarted
        case found(UInt64, runId: String)
        case updated(UInt64, Projection)
        case settled(UInt64)
        /// It was the replay of a run the chat already has; the lookup goes on.
        case setAside(UInt64)
        /// The lookup returned without the run having ended.
        case lookupReturned(UInt64)
        case ended(UInt64)
        case answeredLocally(String)
        case answerUnconfirmed(String)
    }

    enum Effect: Equatable, Sendable {
        case startSettling(UInt64)
        case cancelSettling
        case goLive(Projection)
    }

    private(set) var state: State = .idle
    /// Moves on with every lookup and every ending, so whatever a lookup left
    /// waiting finds itself out of date.
    private(set) var generation: UInt64 = 0

    var projection: Projection? {
        switch state {
        case .idle, .looking: nil
        case .settling(let run), .live(let run): run
        }
    }

    var isLive: Bool {
        if case .live = state { return true }
        return false
    }

    mutating func handle(_ event: Event) -> [Effect] {
        if let generation = event.generation, generation != self.generation { return [] }
        switch (event, state) {
        case (.lookupStarted, .idle):
            generation &+= 1
            state = .looking
            return []
        // A lookup that broke off left its run here; the next one resumes it.
        case (.lookupStarted, .live):
            generation &+= 1
            return []
        case (.found(_, let runId), .looking):
            state = .settling(Projection(runId: runId))
            return [.startSettling(generation)]
        case (.updated(_, let run), .settling):
            state = .settling(run)
            return []
        case (.updated(_, let run), .live):
            state = .live(run)
            return []
        case (.settled, .settling(let run)):
            guard !run.isEnded else { return [] }
            state = .live(run)
            return [.goLive(run)]
        case (.setAside, .settling):
            state = .looking
            return [.cancelSettling]
        case (.setAside, .live):
            return []
        case (.lookupReturned, .looking):
            state = .idle
            return []
        // Nothing of it was shown, so the next lookup starts it over.
        case (.lookupReturned, .settling):
            state = .idle
            return [.cancelSettling]
        case (.lookupReturned, .idle), (.lookupReturned, .live):
            return []
        case (.ended, .idle), (.ended, .looking), (.ended, .settling), (.ended, .live):
            generation &+= 1
            state = .idle
            return [.cancelSettling]
        case (.answeredLocally(let id), .settling(var run)):
            run.markAnsweredLocally(id)
            state = .settling(run)
            return []
        case (.answeredLocally(let id), .live(var run)):
            run.markAnsweredLocally(id)
            state = .live(run)
            return []
        case (.answerUnconfirmed(let id), .settling(var run)):
            run.answerUnconfirmed(id)
            state = .settling(run)
            return []
        case (.answerUnconfirmed(let id), .live(var run)):
            run.answerUnconfirmed(id)
            state = .live(run)
            return []
        // The run can end while its answer is on the way.
        case (.answeredLocally, .idle), (.answeredLocally, .looking),
             (.answerUnconfirmed, .idle), (.answerUnconfirmed, .looking):
            return []
        case (.lookupStarted, .looking), (.lookupStarted, .settling),
             (.found, .idle), (.found, .settling), (.found, .live),
             (.updated, .idle), (.updated, .looking),
             (.settled, .idle), (.settled, .looking), (.settled, .live),
             (.setAside, .idle), (.setAside, .looking):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []
        }
    }
}

private extension AidenForeignRunMachine.Event {
    var generation: UInt64? {
        switch self {
        case .lookupStarted, .answeredLocally, .answerUnconfirmed: nil
        case .found(let generation, _), .updated(let generation, _), .settled(let generation),
             .setAside(let generation), .lookupReturned(let generation), .ended(let generation): generation
        }
    }
}

/// Owns foreign-run discovery, foreground probing, attach/reconnect looping,
/// settle debouncing, and bounded transcript recovery for a chat.
///
/// Extracted from `AidenChatViewModel+ForeignRuns.swift` so the 6-condition
/// currency fence, generation counters, probe backoff, and attach loop can be
/// reasoned about and unit-tested independently of the full chat screen model.
@MainActor
final class AidenForeignRunObserver {
    /// Frames retained from an already finished run arrive back to back.
    /// Publishing waits for this quiet period so opening a chat never replays
    /// a finished run as if it were live.
    static let settleInterval: Duration = .milliseconds(400)
    static let maxReconnects = 3
    static let maxReconcileAttempts = 6
    /// A run the roster announced may not be registered on the Mac yet when
    /// the phone first asks for it; one retry after this long covers that.
    static let announcedRunRetryDelay: Duration = .milliseconds(400)

    /// Why the phone is looking for a run it did not start.
    enum AttachReason: Equatable, Sendable {
        /// The chat opened or reloaded; its transcript was just read.
        case load
        /// The agent roster reported a new turn.
        case announcedTurn
        /// The first roster this chat received named a turn. It is usually the
        /// last finished one, so a missing run is not looked for again.
        case firstRosterTurn
        /// A foreground check on a device that cannot read the agent roster.
        case probe
    }

    /// The five external inputs combined with `generation` to form the
    /// 6-condition `isCurrentForeignRun` invariant.
    struct CurrencyInputs: Equatable, Sendable {
        let isTaskCancelled: Bool
        let isRemoved: Bool
        let isContextLive: Bool
        let hasActiveStream: Bool
        let isStarting: Bool
    }

    enum ProbeStep: Equatable, Sendable {
        case stop
        case deferWhileBusy
        case attach(AidenRemoteRequestContext)
    }

    enum Phase: Equatable, Sendable {
        case idle
        case attaching(generation: UInt64, isProbeLookup: Bool)
        case settling(generation: UInt64, runId: String, isProbeLookup: Bool)
        case live(generation: UInt64, runId: String)
    }

    /// Host callbacks connecting the observer to the chat model (or a test harness).
    struct Host {
        var currencyInputs: @MainActor (AidenRemoteRequestContext) -> CurrencyInputs
        var isRemoved: @MainActor () -> Bool
        var hasActiveStream: @MainActor () -> Bool
        var openEventStream: @MainActor (AidenRemoteRequestContext, AidenForeignRunProjection?) throws -> AsyncThrowingStream<AidenRemoteRunEvent, Error>
        var handleCredentialRevocation: @MainActor (Error, AidenRemoteRequestContext) async -> Bool
        var reconcileChat: @MainActor (AidenRemoteRequestContext) async -> Bool
        var bumpTranscriptGeneration: @MainActor () -> Void
        var onGoLive: @MainActor (AidenForeignRunProjection, AidenRemoteRequestContext) async -> Void
        var onPublishUpdate: @MainActor (AidenForeignRunProjection, Bool, AidenRemoteRequestContext) -> Void
        var onPerformEffect: @MainActor (AidenForeignRunProjection.Effect, String, AidenRemoteRequestContext) async -> Bool
        var onReconnectExhaustedLive: @MainActor (String, AidenRemoteRequestContext) async -> Void
        var onFlushBeforeQuietEnd: @MainActor () -> Void
        var onEndedQuietlyLive: @MainActor (AidenRemoteRunEndState?, Bool) -> Void
        var onClearLiveOutput: @MainActor () -> Void
        var onClearLiveOutputAndPrompts: @MainActor () -> Void
        var onObservationFinished: @MainActor () -> Void
    }

    /// Delay before the foreground probe's next check, after `idleProbes`
    /// consecutive checks that found nothing live: 5s, 10s, 20s, then 30s.
    static func probeDelay(afterIdleProbes idleProbes: Int) -> Duration {
        .seconds(min(30, 5 << min(max(idleProbes, 0), 3)))
    }

    private var machine = AidenForeignRunMachine()
    private var lookup = AidenTaskSlot<UInt64>()
    private var settling = AidenTaskSlot<UInt64>()
    /// Bounded transcript recovery after a foreign run ended but its re-read failed.
    private var recovery = AidenTaskSlot<UUID>()
    private var probe = AidenTaskSlot<UUID>()
    private(set) var lookupIsProbes = false

    var projection: AidenForeignRunProjection? { machine.projection }
    var isLive: Bool { machine.isLive }
    var generation: UInt64 { machine.generation }
    var attachTask: Task<Void, Never>? { lookup.task }
    var reconcileTask: Task<Void, Never>? { recovery.task }
    /// The last run this chat showed live or found already finished, so a
    /// later attach can tell a new run from one the transcript already holds.
    var accountedRunId: String?
    /// How many foreign runs went live; the probe resets its backoff on one.
    private(set) var shownLiveCount = 0
    /// A turn the roster announced while another lookup was in flight, or
    /// while this phone restored its own stream.
    private(set) var turnAwaitingLookup: AttachReason?

    /// Waits between foreground probes for a foreign run; tests shorten it.
    var probeSleep: @Sendable (Duration) async throws -> Void = {
        try await Task.sleep(for: $0)
    }
    /// Waits before looking again for an announced run; tests shorten it.
    var announcedRunRetrySleep: @Sendable (Duration) async throws -> Void = {
        try await Task.sleep(for: $0)
    }
    /// Waits before reconnecting an interrupted attach; tests shorten it.
    var reconnectSleep: @Sendable (Duration) async throws -> Void = {
        try await Task.sleep(for: $0)
    }
    /// Quiet period before promoting a replay to live; tests shorten it.
    var settleSleep: @Sendable (Duration) async throws -> Void = {
        try await Task.sleep(for: $0)
    }
    /// Waits between bounded recovery transcript re-reads; tests shorten it.
    var reconcileSleep: @Sendable (Duration) async throws -> Void = {
        try await Task.sleep(for: $0)
    }

    deinit {
        lookup.task?.cancel()
        settling.task?.cancel()
        recovery.task?.cancel()
        probe.task?.cancel()
    }

    var isObservingLive: Bool { isLive }
    var isLookingForRun: Bool { lookup.isRunning }
    var isProbing: Bool { probe.isRunning }

    var phase: Phase {
        switch machine.state {
        case .idle: .idle
        case .looking: .attaching(generation: generation, isProbeLookup: lookupIsProbes)
        case .settling(let run): .settling(generation: generation, runId: run.runId, isProbeLookup: lookupIsProbes)
        case .live(let run): .live(generation: generation, runId: run.runId)
        }
    }

    /// The 6-condition currency fence: task active, chat not removed, generation
    /// matches, owner context live, no owned active stream, and not starting a send.
    func isCurrent(generation: UInt64, inputs: CurrencyInputs) -> Bool {
        !inputs.isTaskCancelled
            && !inputs.isRemoved
            && generation == self.generation
            && inputs.isContextLive
            && !inputs.hasActiveStream
            && !inputs.isStarting
    }

    /// A send, this phone's own stream, a newly live foreign run or a removed
    /// pairing owns the live state from then on.
    func isRecoveryFenced(inputs: CurrencyInputs) -> Bool {
        inputs.isTaskCancelled
            || inputs.isRemoved
            || !inputs.isContextLive
            || inputs.hasActiveStream
            || inputs.isStarting
            || isLive
    }

    /// Queues an announced turn while an attach or stream restoration is in flight.
    /// A newer `.announcedTurn` keeps precedence over `.firstRosterTurn`.
    func queueAnnouncedTurn(reason: AttachReason) {
        if turnAwaitingLookup != .announcedTurn {
            turnAwaitingLookup = reason
        }
    }

    /// Consumes a queued announced turn when no lookup is in flight.
    func consumeQueuedAnnouncedTurn() -> AttachReason? {
        guard let reason = turnAwaitingLookup, !lookup.isRunning, !Task.isCancelled else { return nil }
        turnAwaitingLookup = nil
        return reason
    }

    func markAnsweredLocally(_ promptId: String) {
        _ = machine.handle(.answeredLocally(promptId))
    }

    func answerUnconfirmed(_ promptId: String) {
        _ = machine.handle(.answerUnconfirmed(promptId))
    }

    /// Starts one observation task if none is in flight. Returns the task so a
    /// probe loop or test can await it.
    @discardableResult
    func startObservation(
        context: AidenRemoteRequestContext,
        reason: AttachReason,
        host: Host
    ) -> Task<Void, Never>? {
        guard !lookup.isRunning else { return nil }
        _ = machine.handle(.lookupStarted)
        let activeGeneration = generation
        lookupIsProbes = reason == .probe
        return lookup.start(activeGeneration) { [weak self] in
            guard let self else { return }
            await self.observe(
                context: context,
                generation: activeGeneration,
                reason: reason,
                host: host
            )
            host.onObservationFinished()
        }
    }

    /// Starts the foreground check for runs started elsewhere on a device that
    /// cannot read the agent roster.
    func startProbeIfNeeded(
        canStart: Bool,
        nextStep: @escaping @MainActor () -> ProbeStep,
        startAttach: @escaping @MainActor (AidenRemoteRequestContext, AttachReason) -> Task<Void, Never>?
    ) {
        guard canStart, !probe.isRunning else { return }
        let probeID = UUID()
        probe.start(probeID) { [weak self] in
            guard let self else { return }
            await self.probeForForeignRuns(id: probeID, nextStep: nextStep, startAttach: startAttach)
            self.probe.finish(probeID)
        }
    }

    /// Stops foreground probing and cancels a still-unsettled probe lookup.
    /// Returns true if live output should be cleared.
    func stopProbe(hasActiveStream: Bool, onClearLiveOutputAndPrompts: () -> Void) {
        probe.cancel()
        // Its lookup goes too, or it asks the machine again after the chat has
        // left. A run it found stays on, as any live run does.
        guard lookupIsProbes, lookup.isRunning, projection == nil else { return }
        lookup.task?.cancel()
        endObservation(
            preservingRecovery: true,
            hasActiveStream: hasActiveStream,
            onClearLiveOutputAndPrompts: onClearLiveOutputAndPrompts
        )
    }

    /// Stops observing, and drops a turn announced during the stopped lookup.
    func stopObservation(hasActiveStream: Bool, onClearLiveOutputAndPrompts: () -> Void) {
        turnAwaitingLookup = nil
        lookup.task?.cancel()
        endObservation(
            preservingRecovery: false,
            hasActiveStream: hasActiveStream,
            onClearLiveOutputAndPrompts: onClearLiveOutputAndPrompts
        )
    }

    /// Ends observation from within the lookup itself, so a turn announced
    /// while it ran is still looked up once it returns. `preservingRecovery`
    /// keeps a finished run's response, still awaiting its transcript, on
    /// screen while a later attach finds nothing live.
    func endObservation(
        preservingRecovery: Bool,
        hasActiveStream: Bool,
        onClearLiveOutputAndPrompts: () -> Void
    ) {
        // An ended run still awaiting its transcript is presented too.
        var wasLive = isLive
        end()
        if !preservingRecovery, recovery.cancel() != nil { wasLive = true }
        if wasLive, !hasActiveStream {
            onClearLiveOutputAndPrompts()
        }
    }

    /// Lets go of the lookup without cancelling it: this is often its own doing.
    private func end() {
        lookup.finish(generation)
        if machine.handle(.ended(generation)).contains(.cancelSettling) { settling.cancel() }
    }

    // MARK: - Probe loop

    private func probeForForeignRuns(
        id: UUID,
        nextStep: @MainActor () -> ProbeStep,
        startAttach: @MainActor (AidenRemoteRequestContext, AttachReason) -> Task<Void, Never>?
    ) async {
        var idleProbes = 0
        while probe.token == id, !Task.isCancelled {
            do {
                try await probeSleep(Self.probeDelay(afterIdleProbes: idleProbes))
            } catch {
                return
            }
            guard probe.token == id, !Task.isCancelled else { return }
            switch nextStep() {
            case .stop:
                return
            case .deferWhileBusy:
                // A reply is already live here; check again soon after it ends.
                idleProbes = 0
                continue
            case let .attach(context):
                if lookup.isRunning {
                    idleProbes = 0
                    continue
                }
                let shownLive = shownLiveCount
                guard let attach = startAttach(context, .probe) else { return }
                await attach.value
                idleProbes = shownLiveCount == shownLive ? idleProbes + 1 : 0
            }
        }
    }

    // MARK: - Attach loop

    private enum ForeignRunStep {
        case keepObserving
        case stop
        /// A finished run replayed on attach: nothing to show live.
        case endedBeforeAttach(runId: String)
    }

    private func isCurrent(
        generation activeGeneration: UInt64,
        context: AidenRemoteRequestContext,
        host: Host
    ) -> Bool {
        isCurrent(generation: activeGeneration, inputs: host.currencyInputs(context))
    }

    private func observe(
        context: AidenRemoteRequestContext,
        generation activeGeneration: UInt64,
        reason: AttachReason,
        host: Host
    ) async {
        defer {
            if lookup.finish(activeGeneration),
               machine.handle(.lookupReturned(activeGeneration)).contains(.cancelSettling) {
                settling.cancel()
            }
        }
        var reconnects = 0
        var retriedAnnouncedRun = false
        let announcedRetrySleep = announcedRunRetrySleep
        func retryAnnouncedRun() async -> Bool {
            guard reason == .announcedTurn, !retriedAnnouncedRun else { return false }
            retriedAnnouncedRun = true
            try? await announcedRetrySleep(Self.announcedRunRetryDelay)
            return true
        }
        attach: while isCurrent(generation: activeGeneration, context: context, host: host) {
            let events: AsyncThrowingStream<AidenRemoteRunEvent, Error>
            do {
                events = try host.openEventStream(context, projection)
            } catch {
                return
            }
            do {
                for try await event in events {
                    guard isCurrent(generation: activeGeneration, context: context, host: host) else { return }
                    reconnects = 0
                    switch await applyEvent(event, context: context, generation: activeGeneration, host: host) {
                    case .keepObserving:
                        continue
                    case .stop:
                        return
                    case let .endedBeforeAttach(runId):
                        let isNewRun = runId != accountedRunId
                        if !isNewRun {
                            // The newest retained run is one already accounted
                            // for: an announced run may not be registered yet.
                            if machine.handle(.setAside(activeGeneration)).contains(.cancelSettling) { settling.cancel() }
                            if await retryAnnouncedRun() { continue attach }
                        }
                        // The load may have read the transcript before the Mac
                        // committed the reply. Terminal replay settles that read
                        // even though historical activity stays off screen.
                        guard isCurrent(generation: activeGeneration, context: context, host: host) else { return }
                        accountedRunId = runId
                        await endQuietly(context: context, reconcile: isNewRun, host: host)
                        return
                    }
                }
            } catch let error where aidenIsCancellation(error) {
                return
            } catch {
                if await host.handleCredentialRevocation(error, context) {
                    stopObservation(
                        hasActiveStream: host.hasActiveStream(),
                        onClearLiveOutputAndPrompts: host.onClearLiveOutputAndPrompts
                    )
                    return
                }
                guard isCurrent(generation: activeGeneration, context: context, host: host) else { return }
                if case let .server(statusCode, _)? = error as? AidenRemoteClientError,
                   statusCode < 500 {
                    // No retained run (run_gone), or this device may not see it.
                    let neverFound = projection == nil
                    if statusCode == 404, neverFound, await retryAnnouncedRun() { continue attach }
                    if statusCode == 404, neverFound, reason == .announcedTurn {
                        // The announced run cannot be observed; its outcome
                        // still reaches the transcript.
                        _ = await host.reconcileChat(context)
                        guard activeGeneration == generation else { return }
                    }
                    await endQuietly(context: context, reconcile: isLive, host: host)
                    return
                }
            }
            reconnects += 1
            guard reconnects <= Self.maxReconnects,
                  isCurrent(generation: activeGeneration, context: context, host: host) else { break }
            try? await reconnectSleep(.seconds(reconnects))
        }
        guard activeGeneration == generation, !host.isRemoved() else { return }
        if isLive, let runId = projection?.runId {
            await host.onReconnectExhaustedLive(runId, context)
            await endQuietly(context: context, reconcile: true, host: host)
        } else {
            endObservation(
                preservingRecovery: true,
                hasActiveStream: host.hasActiveStream(),
                onClearLiveOutputAndPrompts: host.onClearLiveOutputAndPrompts
            )
        }
    }

    private func applyEvent(
        _ event: AidenRemoteRunEvent,
        context: AidenRemoteRequestContext,
        generation activeGeneration: UInt64,
        host: Host
    ) async -> ForeignRunStep {
        if projection == nil, machine.handle(.found(activeGeneration, runId: event.runId)).contains(.startSettling(activeGeneration)) {
            scheduleSettle(context: context, generation: activeGeneration, host: host)
        }
        guard var current = projection else { return .stop }
        let effects = current.apply(event)
        _ = machine.handle(.updated(activeGeneration, current))
        guard isLive else {
            return current.isEnded ? .endedBeforeAttach(runId: current.runId) : .keepObserving
        }
        var flushesText = true
        if case let .content(content) = event.kind {
            flushesText = content.type != .textDelta && content.type != .heartbeat
        }
        host.onPublishUpdate(current, flushesText, context)
        for effect in effects {
            guard isCurrent(generation: activeGeneration, context: context, host: host) else { return .stop }
            if await host.onPerformEffect(effect, current.runId, context) {
                await endQuietly(context: context, reconcile: true, host: host)
                return .stop
            }
        }
        return .keepObserving
    }

    private func scheduleSettle(
        context: AidenRemoteRequestContext,
        generation activeGeneration: UInt64,
        host: Host
    ) {
        let sleep = settleSleep
        settling.start(activeGeneration) { [weak self] in
            try? await sleep(Self.settleInterval)
            guard !Task.isCancelled, let self,
                  self.isCurrent(generation: activeGeneration, context: context, host: host) else { return }
            for case .goLive(let current) in self.machine.handle(.settled(activeGeneration)) {
                await self.goLive(current, context: context, host: host)
            }
        }
    }

    private func goLive(
        _ current: AidenForeignRunProjection,
        context: AidenRemoteRequestContext,
        host: Host
    ) async {
        // A newly live run owns the live output from here on.
        recovery.cancel()
        accountedRunId = current.runId
        shownLiveCount += 1
        await host.onGoLive(current, context)
    }

    private func endQuietly(
        context: AidenRemoteRequestContext,
        reconcile: Bool,
        host: Host
    ) async {
        if isLive, !host.hasActiveStream() {
            host.onFlushBeforeQuietEnd()
        }
        let activeGeneration = generation
        var reconciled = true
        if reconcile {
            reconciled = await host.reconcileChat(context)
        }
        guard isCurrent(generation: activeGeneration, context: context, host: host) else { return }
        let wasLive = isLive
        let finalState = projection?.endState
        end()
        guard !host.hasActiveStream() else { return }
        if !wasLive {
            if !reconciled {
                scheduleReconciliation(context: context, host: host)
            }
            return
        }
        host.onEndedQuietlyLive(finalState, reconciled)
        if !reconciled {
            scheduleReconciliation(context: context, host: host)
        }
    }

    private func scheduleReconciliation(
        context: AidenRemoteRequestContext,
        host: Host
    ) {
        guard !recovery.isRunning else { return }
        let sleep = reconcileSleep
        let recoveryID = UUID()
        recovery.start(recoveryID) { [weak self] in
            defer { self?.recovery.finish(recoveryID) }
            var attempt = 0
            while attempt < Self.maxReconcileAttempts {
                let delay = AidenTerminalReconciliation.retryDelayMilliseconds(attempt: attempt)
                do {
                    try await sleep(.milliseconds(delay))
                } catch {
                    return
                }
                let inputs = host.currencyInputs(context)
                // A send that fails leaves the kept reply on screen, still
                // waiting. One that leaves brings a stream, which ends this.
                if inputs.isStarting { continue }
                guard let self, !self.isRecoveryFenced(inputs: inputs) else { return }
                attempt += 1
                host.bumpTranscriptGeneration()
                if await host.reconcileChat(context) {
                    guard !self.isRecoveryFenced(inputs: host.currencyInputs(context)) else { return }
                    host.onClearLiveOutput()
                    return
                }
            }
        }
    }
}
