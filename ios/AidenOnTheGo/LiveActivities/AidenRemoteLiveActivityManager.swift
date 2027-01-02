import ActivityKit
import Foundation

/// The runs that are going, and what each one shows: on a card of its own, or
/// on a row of its Mac's summary. Only the system knows which cards are still
/// up, so the manager picks: a run's card while one is up and isn't merging,
/// its row otherwise.
struct AidenRunCardMachine: Equatable, Sendable {
    typealias Content = AgentRunActivityAttributes.ContentState
    typealias Summary = AidenRunsSummaryActivityAttributes.ContentState
    typealias Reducer = AgentRunActivityStateReducer
    /// The activity's own id.
    typealias CardID = String

    struct Run: Hashable, Sendable {
        let instanceID: String
        let streamID: String
    }

    struct Row: Equatable, Sendable {
        var chatID: String
        var content: Content
    }

    enum Card: Equatable, Sendable {
        case showing(Content)
        /// Being folded into its Mac's summary. It stays up until its end
        /// lands, and its run goes to the summary row meanwhile.
        case merging(Content)

        var content: Content {
            switch self {
            case .showing(let content), .merging(let content): content
            }
        }

        fileprivate func with(_ content: Content) -> Card {
            switch self {
            case .showing: .showing(content)
            case .merging: .merging(content)
            }
        }
    }

    struct MergingCard: Equatable, Sendable {
        let id: CardID
        let streamID: String
        let chatID: String
    }

    struct Change: Equatable, Sendable {
        let event: Reducer.Event
        let at: Date
        /// Reply text may not show on the Lock Screen.
        var dropsExcerpt = false
    }

    enum Event: Equatable, Sendable {
        case runStarted(Run)
        case runEnded(Run)
        /// The Mac was revoked or removed.
        case macForgotten(instanceID: String)

        /// A card that is up with this content: just requested, or found after
        /// a relaunch.
        case cardFound(CardID, Content)
        case cardRestarted(CardID, Content)
        case cardChanged(CardID, Change)
        case cardRevoked(CardID, at: Date)
        case cardGone(CardID)

        case mergeBegan(instanceID: String, [MergingCard], adding: String, Row)
        /// The system refused the summary.
        case mergeFailed(instanceID: String, [CardID])
        case mergeEnded([CardID])

        /// What a summary left from before a relaunch says of its runs.
        case rowsFound(instanceID: String, [String: Row])
        case rowChanged(Run, Change)
        case summaryWentStale(instanceID: String)
        case summaryGone(instanceID: String)
    }

    enum Dismissal: Equatable, Sendable {
        case now
        case after(TimeInterval)
    }

    enum Effect: Equatable, Sendable {
        case updateCard(CardID, Content)
        case endCard(CardID, Content, Dismissal)
        case updateSummary(instanceID: String, Summary)
        case endSummary(instanceID: String, Summary)
        case liveRunsChanged(Bool)
    }

    /// Every run started and not yet finished, whether or not it has a card:
    /// background grace keeps alerts going without one.
    private(set) var live: Set<Run> = []
    private(set) var cards: [CardID: Card] = [:]
    /// By Mac, then stream.
    private(set) var rows: [String: [String: Row]] = [:]

    func isMerging(_ id: CardID) -> Bool {
        if case .merging = cards[id] { return true }
        return false
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch event {
        case .runStarted(let run):
            return changeLive { $0.insert(run) }
        case .runEnded(let run):
            return changeLive { $0.remove(run) }
        case .macForgotten(let instanceID):
            rows[instanceID] = nil
            return changeLive { live in live = live.filter { $0.instanceID != instanceID } }

        case .cardFound(let id, let content):
            if let card = cards[id] {
                AidenMachineTrace.refused(event, in: card, by: Self.self)
            } else {
                cards[id] = .showing(content)
            }
            return []
        case .cardRestarted(let id, let content):
            cards[id] = .showing(content)
            return [.updateCard(id, content)]
        case .cardChanged(let id, let change):
            guard let card = cards[id] else { return [] }
            let content = Self.applying(change, to: card.content)
            cards[id] = card.with(content)
            guard case .finished(let status, _, _) = change.event else { return [.updateCard(id, content)] }
            return [.endCard(id, content, .after(status == .complete ? 300 : 30))]
        case .cardRevoked(let id, let now):
            guard let card = cards[id] else { return [] }
            let content = Reducer.reduce(
                .finished(.failed, activity: String(localized: "Connection revoked")),
                state: card.content,
                now: now
            )
            cards[id] = card.with(content)
            return [.endCard(id, content, .now)]
        case .cardGone(let id):
            cards[id] = nil
            return []

        case .mergeBegan(let instanceID, let merging, let streamID, let row):
            var macRows = rows[instanceID] ?? [:]
            for other in merging {
                guard let content = cards[other.id]?.content else { continue }
                cards[other.id] = .merging(content)
                macRows[other.streamID] = Row(chatID: other.chatID, content: content)
            }
            // A run already on the summary is reattaching: its row keeps what
            // it last showed, and the status that follows brings it up to date.
            // One that had finished starts over.
            if macRows[streamID]?.content.isFinal != false { macRows[streamID] = row }
            rows[instanceID] = macRows
            return [.updateSummary(instanceID: instanceID, summary(for: instanceID))]
        case .mergeFailed(let instanceID, let ids):
            rows[instanceID] = nil
            for id in ids {
                guard case .merging(let content) = cards[id] else { continue }
                cards[id] = .showing(content)
            }
            return []
        case .mergeEnded(let ids):
            for id in ids where isMerging(id) { cards[id] = nil }
            return []

        case .rowsFound(let instanceID, let found):
            if rows[instanceID]?.isEmpty != false { rows[instanceID] = found }
            return []
        case .rowChanged(let run, let change):
            guard var row = rows[run.instanceID]?[run.streamID] else { return [] }
            row.content = Self.applying(change, to: row.content)
            rows[run.instanceID]?[run.streamID] = row
            let summary = summary(for: run.instanceID)
            guard summary.rows.allSatisfy(\.isFinal) else {
                return [.updateSummary(instanceID: run.instanceID, summary)]
            }
            rows[run.instanceID] = nil
            return [.endSummary(instanceID: run.instanceID, summary)]
        case .summaryWentStale(let instanceID):
            var summary = summary(for: instanceID)
            guard summary.rows.contains(where: { !$0.isFinal }) else { return [] }
            summary.isStale = true
            return [.updateSummary(instanceID: instanceID, summary)]
        case .summaryGone(let instanceID):
            rows[instanceID] = nil
            return []
        }
    }

    private static func applying(_ change: Change, to content: Content) -> Content {
        let next = Reducer.reduce(change.event, state: content, now: change.at)
        guard change.dropsExcerpt, !next.responseExcerpt.isEmpty else { return next }
        return Reducer.reduce(.excerptCleared, state: next)
    }

    private mutating func changeLive(_ change: (inout Set<Run>) -> Void) -> [Effect] {
        let hadRuns = !live.isEmpty
        change(&live)
        return live.isEmpty == hadRuns ? [.liveRunsChanged(!live.isEmpty)] : []
    }

    private func summary(for instanceID: String) -> Summary {
        let rows = (rows[instanceID] ?? [:]).map { streamID, row in
            AidenRunsSummaryActivityAttributes.Row(
                streamID: streamID,
                chatID: row.chatID,
                title: row.content.sessionTitle,
                status: row.content.status,
                updatedAt: row.content.updatedAt,
                isFinal: row.content.isFinal,
                isStale: row.content.isStale && !row.content.isFinal
            )
        }
        // A run still going that was marked stale (its status may be old)
        // makes the summary read as old until that run's next real update.
        return Summary(rows: AidenRunsSummaryPolicy.ordered(rows), isStale: rows.contains(where: \.isStale))
    }
}

/// Owns the app-side Live Activity lifecycle. The widget renders only the
/// bounded state written here and never receives network credentials.
@MainActor
final class AidenRemoteLiveActivityManager {
    /// The unit-test host never drives the device's ActivityKit through the
    /// shared manager (chat models, coordinator purges): ActivityKit is
    /// system-wide and slow on loaded simulators, and those flows await it
    /// before transcript reads and purges. ActivityKit tests build their own
    /// managers.
    static let shared = AidenRemoteLiveActivityManager(
        drivesActivityKit: ProcessInfo.processInfo.environment["XCTestConfigurationFilePath"] == nil
    )

    /// ActivityKit budgets updates, so streamed tokens, reasoning, and tool
    /// churn coalesce to the newest state at most once per interval. Phase
    /// changes (status, approval, stale, end) bypass the window.
    static let coalescedUpdateInterval: Duration = .seconds(1)

    private enum UpdateUrgency {
        case coalesced
        case immediate
    }

    private typealias Machine = AidenRunCardMachine
    private typealias Run = AidenRunCardMachine.Run
    private typealias ContentState = AgentRunActivityAttributes.ContentState
    private typealias SummaryActivity = Activity<AidenRunsSummaryActivityAttributes>
    private typealias SummaryState = AidenRunsSummaryActivityAttributes.ContentState

    private let preferences: @MainActor () -> AidenNotificationPreferences
    /// False keeps this manager off the device's ActivityKit entirely: it
    /// requests, updates and ends nothing and sees no existing activities.
    private let drivesActivityKit: Bool
    private var currentActivity: Activity<AgentRunActivityAttributes>?
    private var machine = AidenRunCardMachine()
    private var throttleByActivityID: [String: AidenLatestValueThrottle<ContentState>] = [:]
    private var summaryThrottleByID: [String: AidenLatestValueThrottle<SummaryState>] = [:]
    /// The system lists a summary as up, with its older rows, for a moment
    /// after it was ended. Those rows are not runs to take over.
    private var endedSummaryIDs: Set<String> = []

    /// Whether any run is still going on any Mac, merged into a summary or not.
    var hasLiveRuns: Bool { !machine.live.isEmpty }

    /// Called once each time `hasLiveRuns` flips.
    var onLiveRunsChange: (@MainActor (Bool) -> Void)?

    /// `preferences` defaults to the person's saved ones in `defaults`.
    init(
        defaults: UserDefaults = .standard,
        drivesActivityKit: Bool = true,
        preferences: (@MainActor () -> AidenNotificationPreferences)? = nil
    ) {
        self.drivesActivityKit = drivesActivityKit
        self.preferences = preferences ?? { AidenNotificationPreferences.load(from: defaults) }
    }

    private var systemActivities: [Activity<AgentRunActivityAttributes>] {
        drivesActivityKit ? Activity<AgentRunActivityAttributes>.activities : []
    }

    private var systemSummaries: [SummaryActivity] {
        drivesActivityKit ? SummaryActivity.activities : []
    }

    /// Settings → Notifications → Reply text on Lock Screen (off by
    /// default). Turning off Show message text in alerts also keeps reply
    /// text off the Lock Screen: a Live Activity shows even where iOS would
    /// hide a notification's preview.
    var includesResponseExcerpts: Bool {
        let preferences = preferences()
        return preferences.replyTextOnLockScreen && preferences.showMessageText
    }

    static func matches(
        _ attributes: AgentRunActivityAttributes,
        instanceID: String,
        streamID: String
    ) -> Bool {
        attributes.instanceID == instanceID && attributes.streamID == streamID
    }

    /// A second live run on the same Mac turns that Mac's cards into one
    /// summary card, named after `machineName`.
    func start(
        instanceID: String,
        deviceID: String? = nil,
        chatID: String,
        title: String,
        streamID: String,
        machineName: String = String(localized: "your computer")
    ) async {
        await run(send(.runStarted(Run(instanceID: instanceID, streamID: streamID))))
        guard drivesActivityKit, ActivityAuthorizationInfo().areActivitiesEnabled else { return }
        let startedAt = Date()
        let attributes = AgentRunActivityAttributes(
            instanceID: instanceID,
            deviceID: deviceID,
            sessionID: chatID,
            sessionTitle: title,
            streamID: streamID,
            startedAt: startedAt
        )
        let state = AgentRunActivityStateReducer.initialState(
            sessionID: chatID,
            sessionTitle: title,
            startedAt: startedAt
        )

        if let existing = activity(instanceID: instanceID, streamID: streamID) {
            currentActivity = existing
            await run(send(.cardRestarted(existing.id, state)), card: existing)
            return
        }

        let others = systemActivities.filter {
            $0.attributes.instanceID == instanceID && isLive($0) && !shownContent(of: $0).isFinal
                && !machine.isMerging($0.id)
        }
        if summary(for: instanceID) != nil || !others.isEmpty {
            await mergeIntoSummary(
                instanceID: instanceID,
                deviceID: deviceID,
                machineName: machineName,
                others: others,
                adding: streamID,
                row: Machine.Row(chatID: chatID, content: state)
            )
            return
        }

        do {
            let activity = try Activity.request(
                attributes: attributes,
                content: content(for: state),
                pushType: nil
            )
            currentActivity = activity
            send(.cardFound(activity.id, state))
            throttle(for: activity).markDelivered(state)
        } catch {
            currentActivity = nil
            AidenDiagnostics.record(.liveActivity, event: .liveActivityFailed, outcome: .degraded, code: .unavailable)
        }
    }

    func updateStatus(
        instanceID: String,
        streamID: String,
        state: AidenStreamState
    ) async {
        switch state {
        case .queued, .reconciling:
            await update(
                instanceID: instanceID,
                streamID: streamID,
                .statusRefreshed(.starting, activity: String(localized: "Starting response")),
                urgency: .immediate
            )
        case .running:
            await update(
                instanceID: instanceID,
                streamID: streamID,
                .statusRefreshed(.responding, activity: String(localized: "Writing response")),
                urgency: .immediate
            )
        case .waitingForApproval:
            await update(instanceID: instanceID, streamID: streamID, .waitingRefreshed, urgency: .immediate)
        case .done:
            await finish(instanceID: instanceID, streamID: streamID, status: .complete, message: String(localized: "Response complete"))
        case .error, .interrupted:
            await finish(instanceID: instanceID, streamID: streamID, status: .failed, message: String(localized: "Response failed"))
        case .cancelled:
            await finish(instanceID: instanceID, streamID: streamID, status: .cancelled, message: String(localized: "Response cancelled"))
        }
    }

    func appendResponse(_ text: String, instanceID: String, streamID: String) async {
        // The run is writing either way; what it writes is only kept if it may show.
        await update(instanceID: instanceID, streamID: streamID, .token(includesResponseExcerpts ? text : " "))
    }

    func reasoning(instanceID: String, streamID: String) async {
        await update(instanceID: instanceID, streamID: streamID, .reasoning)
    }

    func toolStarted(name: String?, instanceID: String, streamID: String) async {
        await update(instanceID: instanceID, streamID: streamID, .toolStarted(name: name))
    }

    func toolFinished(instanceID: String, streamID: String) async {
        await update(instanceID: instanceID, streamID: streamID, .toolCompleted)
    }

    /// `target` is set only when this device may answer the approval, so
    /// the card can offer Deny.
    func approvalRequired(instanceID: String, streamID: String, target: AgentRunApprovalTarget?) async {
        await update(instanceID: instanceID, streamID: streamID, .approvalRequired(target), urgency: .immediate)
    }

    /// An approval answered from a card or notification: every card still
    /// waiting on it shows the answer and drops its buttons. A nil decision
    /// means it was settled elsewhere without saying how.
    func approvalAnswered(approvalID: String, decision: AgentRunApprovalAnswer?) async {
        for activity in systemActivities where isLive(activity) {
            guard shownContent(of: activity).approval?.approvalID == approvalID else { continue }
            currentActivity = activity
            await change(activity, .approvalAnswered(decision))
        }
        for (instanceID, rows) in machine.rows {
            for (streamID, row) in rows where row.content.approval?.approvalID == approvalID {
                await changeRow(of: Run(instanceID: instanceID, streamID: streamID), .approvalAnswered(decision))
            }
        }
    }

    /// A reply sent from a notification: every card for that chat still
    /// asking stops asking. `landed` is false when the question was already
    /// answered or gone, so the card says it no longer waits.
    func questionAnswered(instanceID: String, chatID: String, landed: Bool) async {
        let event: AgentRunActivityStateReducer.Event = landed ? .questionAnswered : .approvalAnswered(nil)
        for activity in systemActivities where isLive(activity) && activity.attributes.instanceID == instanceID
            && activity.attributes.sessionID == chatID && !machine.isMerging(activity.id) {
            guard shownContent(of: activity).status == .waitingForAnswer else { continue }
            currentActivity = activity
            await change(activity, event)
        }
        // A Reply can launch a fresh process: read the rows off the summary.
        if let summary = summary(for: instanceID) { rehydrateRows(from: summary) }
        for (streamID, row) in machine.rows[instanceID] ?? [:]
        where row.chatID == chatID && row.content.status == .waitingForAnswer {
            await changeRow(of: Run(instanceID: instanceID, streamID: streamID), event)
        }
    }

    func questionRequired(instanceID: String, streamID: String) async {
        await update(instanceID: instanceID, streamID: streamID, .questionRequired, urgency: .immediate)
    }

    func markStale(instanceID: String, streamID: String) async {
        await update(instanceID: instanceID, streamID: streamID, .wentStale, urgency: .immediate)
    }

    func markAllStale() async {
        for activity in systemActivities where isLive(activity) {
            await change(activity, .wentStale)
        }
        for summary in systemSummaries where isUp(summary) {
            rehydrateRows(from: summary)
            await run(send(.summaryWentStale(instanceID: summary.attributes.instanceID)), summary: summary)
        }
    }

    func endAll(forInstanceID instanceID: String) async {
        for activity in systemActivities
        where activity.attributes.instanceID == instanceID && isLive(activity) {
            _ = shownContent(of: activity)
            await run(send(.cardRevoked(activity.id, at: Date())), card: activity)
        }
        for summary in systemSummaries where summary.attributes.instanceID == instanceID && isLive(summary) {
            send(.summaryGone(instanceID: instanceID))
            await end(summary, state: summary.content.state, dismissalPolicy: .immediate)
        }
        await run(send(.macForgotten(instanceID: instanceID)))
    }

    func finish(
        instanceID: String,
        streamID: String,
        status: AgentRunActivityStatus,
        message: String,
        errorSummary: String? = nil
    ) async {
        await update(
            instanceID: instanceID,
            streamID: streamID,
            .finished(status, activity: message, errorSummary: errorSummary),
            urgency: .immediate
        )
        // Last: this can end the background grace that the final write needs.
        await run(send(.runEnded(Run(instanceID: instanceID, streamID: streamID))))
    }

    /// Reconciles activities persisted by iOS after relaunch against the pinned,
    /// authenticated Aiden client. An unreachable server leaves state stale.
    func reconcile(
        instanceID: String,
        deviceID: String? = nil,
        client: AidenRemoteClient,
        isCurrent: @MainActor () -> Bool
    ) async {
        for activity in systemActivities
        where activity.attributes.instanceID == instanceID && isLive(activity) {
            guard isCurrent() else { return }
            // No stream to ask about, or a run from an older pairing of the machine.
            guard let streamID = activity.attributes.streamID,
                  Self.isSamePairing(activity.attributes.deviceID, deviceID) else {
                discardThrottle(for: activity.id)
                await activity.end(nil, dismissalPolicy: .immediate)
                send(.cardGone(activity.id))
                continue
            }
            _ = shownContent(of: activity)
            do {
                let status = try await client.streamStatus(id: streamID)
                guard isCurrent() else { return }
                currentActivity = activity
                await updateStatus(
                    instanceID: instanceID,
                    streamID: streamID,
                    state: status.state
                )
            } catch {
                guard isCurrent() else { return }
                await change(activity, .wentStale)
            }
        }
        for summary in systemSummaries where summary.attributes.instanceID == instanceID && isUp(summary) {
            guard isCurrent() else { return }
            // A summary from an older pairing of the machine.
            guard Self.isSamePairing(summary.attributes.deviceID, deviceID) else {
                send(.summaryGone(instanceID: instanceID))
                await end(summary, state: summary.content.state, dismissalPolicy: .immediate)
                continue
            }
            rehydrateRows(from: summary)
            for (streamID, row) in machine.rows[instanceID] ?? [:] where !row.content.isFinal {
                guard let status = try? await client.streamStatus(id: streamID) else { continue }
                guard isCurrent() else { return }
                await updateStatus(instanceID: instanceID, streamID: streamID, state: status.state)
            }
        }
    }

    /// Unset on either side counts as a match: an activity from an older build
    /// has no device, and the single-machine reconcile doesn't name one.
    private static func isSamePairing(_ first: String?, _ second: String?) -> Bool {
        guard let first, let second else { return true }
        return first == second
    }

    /// Every machine with a live connection, selected or not.
    func reconcileTargets(of coordinator: AidenRemoteCoordinator) -> [AidenHostConnection] {
        coordinator.hosts.ordered.filter { $0.connectionState == .connected && !$0.isRevoked }
    }

    /// Reconciles each connected machine through its own client, or only the
    /// ones in `instanceIDs`. Machines run side by side, so one that stopped
    /// answering can't hold up the others' activities. The selection plays no part.
    func reconcileConnectedMachines(
        of coordinator: AidenRemoteCoordinator,
        only instanceIDs: Set<String>? = nil
    ) async {
        await withTaskGroup(of: Void.self) { group in
            for connection in reconcileTargets(of: coordinator)
            where instanceIDs?.contains(connection.instanceId) != false {
                guard let owner = try? coordinator.ownerContext(for: connection.instanceId),
                      let client = try? coordinator.remoteClient(for: owner) else { continue }
                group.addTask { @MainActor in
                    await self.reconcile(
                        instanceID: owner.instanceId,
                        deviceID: owner.deviceId,
                        client: client,
                        isCurrent: { coordinator.isLive(owner) }
                    )
                }
            }
        }
    }

    // MARK: Summary card

    private func summary(for instanceID: String) -> SummaryActivity? {
        systemSummaries.first { $0.attributes.instanceID == instanceID && isUp($0) }
    }

    private func isUp(_ summary: SummaryActivity) -> Bool {
        isLive(summary) && !endedSummaryIDs.contains(summary.id)
    }

    /// Requests the Mac's summary (or updates the one there), then ends the
    /// single-run cards it replaces. It stays a summary until every run ends.
    private func mergeIntoSummary(
        instanceID: String,
        deviceID: String?,
        machineName: String,
        others: [Activity<AgentRunActivityAttributes>],
        adding streamID: String,
        row: AidenRunCardMachine.Row
    ) async {
        let existing = summary(for: instanceID)
        if let existing { rehydrateRows(from: existing) }
        // From here on, before the first await, events for these runs land on
        // their summary rows rather than the cards that are ending.
        let effects = send(.mergeBegan(
            instanceID: instanceID,
            others.map {
                Machine.MergingCard(
                    id: $0.id,
                    streamID: $0.attributes.streamID ?? $0.id,
                    chatID: $0.attributes.sessionID
                )
            },
            adding: streamID,
            row
        ))
        if let existing {
            await run(effects, summary: existing)
        } else if case .updateSummary(_, let summaryState)? = effects.first {
            do {
                let activity = try SummaryActivity.request(
                    attributes: AidenRunsSummaryActivityAttributes(
                        instanceID: instanceID,
                        deviceID: deviceID,
                        machineName: machineName
                    ),
                    content: summaryContent(summaryState),
                    pushType: nil
                )
                summaryThrottle(for: activity).markDelivered(summaryState)
            } catch {
                send(.mergeFailed(instanceID: instanceID, others.map(\.id)))
                AidenDiagnostics.record(.liveActivity, event: .liveActivityFailed, outcome: .degraded, code: .unavailable)
                return
            }
        }

        for other in others {
            let state = machine.cards[other.id]?.content ?? other.content.state
            discardThrottle(for: other.id)
            await other.end(content(for: state), dismissalPolicy: .immediate)
            if currentActivity?.id == other.id { currentActivity = nil }
        }
        send(.mergeEnded(others.map(\.id)))
    }

    private func changeRow(
        of run: AidenRunCardMachine.Run,
        _ event: AgentRunActivityStateReducer.Event,
        urgency: UpdateUrgency = .immediate
    ) async {
        guard let summary = summary(for: run.instanceID) else {
            send(.summaryGone(instanceID: run.instanceID))
            return
        }
        rehydrateRows(from: summary)
        let change = Machine.Change(event: event, at: Date(), dropsExcerpt: !includesResponseExcerpts)
        await self.run(send(.rowChanged(run, change)), summary: summary, urgency: urgency)
    }

    /// After a relaunch the summary's rows are all that's left of its runs.
    private func rehydrateRows(from summary: SummaryActivity) {
        let instanceID = summary.attributes.instanceID
        guard machine.rows[instanceID]?.isEmpty != false else { return }
        var rows: [String: Machine.Row] = [:]
        for row in summary.content.state.rows {
            var content = AgentRunActivityStateReducer.initialState(
                sessionID: row.chatID,
                sessionTitle: row.title,
                startedAt: row.updatedAt
            )
            content.status = row.status
            content.updatedAt = row.updatedAt
            content.isFinal = row.isFinal
            content.isStale = row.isStale
            rows[row.streamID] = Machine.Row(chatID: row.chatID, content: content)
        }
        send(.rowsFound(instanceID: instanceID, rows))
    }

    private func end(
        _ summary: SummaryActivity,
        state: SummaryState,
        dismissalPolicy: ActivityUIDismissalPolicy
    ) async {
        endedSummaryIDs.insert(summary.id)
        summaryThrottleByID.removeValue(forKey: summary.id)?.cancel()
        await summary.end(summaryContent(state), dismissalPolicy: dismissalPolicy)
    }

    private func summaryThrottle(for activity: SummaryActivity) -> AidenLatestValueThrottle<SummaryState> {
        if let existing = summaryThrottleByID[activity.id] { return existing }
        let throttle = AidenLatestValueThrottle<SummaryState>(
            interval: Self.coalescedUpdateInterval
        ) { [weak self, weak activity] state in
            guard let self, let activity, self.isLive(activity) else { return }
            await activity.update(self.summaryContent(state))
        }
        summaryThrottleByID[activity.id] = throttle
        return throttle
    }

    private func update(
        instanceID: String,
        streamID: String,
        _ event: AgentRunActivityStateReducer.Event,
        urgency: UpdateUrgency = .coalesced
    ) async {
        guard let activity = activity(instanceID: instanceID, streamID: streamID), isLive(activity) else {
            await changeRow(of: Run(instanceID: instanceID, streamID: streamID), event, urgency: urgency)
            return
        }
        currentActivity = activity
        await change(activity, event, urgency: urgency)
    }

    private func change(
        _ activity: Activity<AgentRunActivityAttributes>,
        _ event: AgentRunActivityStateReducer.Event,
        urgency: UpdateUrgency = .immediate
    ) async {
        _ = shownContent(of: activity)
        let change = Machine.Change(event: event, at: Date(), dropsExcerpt: !includesResponseExcerpts)
        await run(send(.cardChanged(activity.id, change)), card: activity, urgency: urgency)
    }

    @discardableResult
    private func send(_ event: AidenRunCardMachine.Event) -> [AidenRunCardMachine.Effect] {
        machine.handle(event)
    }

    /// The machine has always moved on by now; only the ActivityKit write is
    /// coalesced, so a later urgent update or end carries every token.
    private func run(
        _ effects: [AidenRunCardMachine.Effect],
        card: Activity<AgentRunActivityAttributes>? = nil,
        summary: SummaryActivity? = nil,
        urgency: UpdateUrgency = .immediate
    ) async {
        for effect in effects {
            switch effect {
            case .updateCard(_, let state):
                guard let card else { continue }
                await submit(state, to: throttle(for: card), urgency: urgency)
            case .endCard(let id, let state, let dismissal):
                guard let card else { continue }
                discardThrottle(for: id)
                let policy: ActivityUIDismissalPolicy = switch dismissal {
                case .now: .immediate
                case .after(let seconds): .after(Date().addingTimeInterval(seconds))
                }
                await card.end(content(for: state), dismissalPolicy: policy)
                send(.cardGone(id))
                if currentActivity?.id == id { currentActivity = nil }
            case .updateSummary(_, let state):
                guard let summary else { continue }
                await submit(state, to: summaryThrottle(for: summary), urgency: urgency)
            case .endSummary(_, let state):
                guard let summary else { continue }
                await end(summary, state: state, dismissalPolicy: .after(Date().addingTimeInterval(300)))
            case .liveRunsChanged(let hasLiveRuns):
                onLiveRunsChange?(hasLiveRuns)
            }
        }
    }

    private func submit<Value>(
        _ value: Value,
        to throttle: AidenLatestValueThrottle<Value>,
        urgency: UpdateUrgency
    ) async {
        switch urgency {
        case .coalesced: await throttle.submit(value)
        case .immediate: await throttle.submitUrgent(value)
        }
    }

    private func throttle(
        for activity: Activity<AgentRunActivityAttributes>
    ) -> AidenLatestValueThrottle<ContentState> {
        if let existing = throttleByActivityID[activity.id] { return existing }
        let throttle = AidenLatestValueThrottle<ContentState>(
            interval: Self.coalescedUpdateInterval
        ) { [weak self, weak activity] state in
            guard let self, let activity, self.isLive(activity) else { return }
            await activity.update(self.content(for: state))
        }
        throttleByActivityID[activity.id] = throttle
        return throttle
    }

    private func discardThrottle(for activityID: String) {
        throttleByActivityID.removeValue(forKey: activityID)?.cancel()
    }

    /// A card left from before a relaunch is taken over as the system has it.
    private func shownContent(of activity: Activity<AgentRunActivityAttributes>) -> ContentState {
        if let card = machine.cards[activity.id] { return card.content }
        let state = activity.content.state
        send(.cardFound(activity.id, state))
        return state
    }

    private func activity(instanceID: String, streamID: String) -> Activity<AgentRunActivityAttributes>? {
        if let currentActivity,
           Self.matches(currentActivity.attributes, instanceID: instanceID, streamID: streamID),
           isLive(currentActivity),
           !machine.isMerging(currentActivity.id) {
            return currentActivity
        }
        return systemActivities.first {
            Self.matches($0.attributes, instanceID: instanceID, streamID: streamID)
                && isLive($0)
                && !machine.isMerging($0.id)
        }
    }

    private func isLive<Attributes: ActivityAttributes>(_ activity: Activity<Attributes>) -> Bool {
        activity.activityState == .active || activity.activityState == .stale
    }

    private func summaryContent(_ state: SummaryState) -> ActivityContent<SummaryState> {
        ActivityContent(state: state, staleDate: AidenRunsSummaryPolicy.staleDate(state))
    }

    private func content(for state: AgentRunActivityAttributes.ContentState) -> ActivityContent<AgentRunActivityAttributes.ContentState> {
        ActivityContent(state: state, staleDate: AgentRunFreshness.staleDate(for: state))
    }
}
