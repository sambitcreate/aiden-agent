import Foundation

/// One computer's part of the Usage page: where its figures stand, and the
/// figures themselves when there are any. Each computer only ever reports its
/// own usage; the phone adds them up.
struct AidenUsageHostReading: Identifiable, Equatable {
    enum Phase: Equatable {
        /// Connecting, or its answer is on the way.
        case loading
        /// It answered this time.
        case answered
        /// It can't be reached. Its figures, if any, are the last ones it gave.
        case offline
        /// It was reached but didn't answer. Its figures, if any, are the last ones it gave.
        case failed
        /// Its pairing doesn't share usage with this phone.
        case notShared
    }

    let label: AidenMachineLabel
    let phase: Phase
    /// The figures this answer gave, or the last ones it gave before.
    let summary: AidenUsageSummary?

    var id: String { label.instanceId }

    /// True when its figures go into the totals. A computer with no figures is
    /// left out, never counted as zero.
    var isCounted: Bool { phase != .notShared && summary != nil }

    /// Over the month, a saved summary from an earlier month (from a computer
    /// that hasn't answered since it ended) is left out: its figures are no part
    /// of this month. The newest summary's start says which month is current.
    /// Over 30 days nothing is dropped; the chart's window does that.
    static func currentMonthOnly(_ readings: [AidenUsageHostReading], window: AidenUsageWindow) -> [AidenUsageHostReading] {
        guard window == .month,
              let month = readings.compactMap({ $0.summary.map { String($0.startDate.prefix(7)) } }).max() else {
            return readings
        }
        return readings.map { reading in
            // A computer that answered this time is in its own month, even
            // one a time zone behind the others on the first.
            guard reading.phase != .answered, let summary = reading.summary,
                  String(summary.startDate.prefix(7)) < month else { return reading }
            return AidenUsageHostReading(label: reading.label, phase: reading.phase, summary: nil)
        }
    }

    /// True when the figures shown are the last ones it gave because it can't
    /// answer this time. While it is still answering they aren't called out,
    /// so a reopened page doesn't flash a note for a computer that is online.
    var showsSavedFigures: Bool { isCounted && (phase == .offline || phase == .failed) }
}

/// One model across every counted computer.
struct AidenUsageModelRow: Identifiable, Equatable {
    let id: String
    let label: String
    /// Where it ran (its provider, or that it ran locally), given only when
    /// another shown row has the same name, so the two can be told apart.
    let detail: String?
    let requests: Int
}

/// The Usage page's figures: every counted computer's own usage added up.
struct AidenUsageOverview: Equatable {
    static let dayCount = 30
    static let topModelCount = 3

    /// The span every figure covers.
    let window: AidenUsageWindow
    /// The tokens of the days on the chart, so the figure and the bars
    /// always cover the same days.
    let totalTokens: Int
    /// The runs of every summary that reaches into those days.
    let totalRequests: Int
    /// The last 30 days, or this month's days so far, oldest first, ending on
    /// the newest day any computer reported.
    let days: [AidenUsageDayTotal]
    /// Hosted cost across the counted computers, in dollars.
    let hostedCostUsd: Double
    /// Hosted runs with no listed price, so the cost leaves them out.
    let unpricedHostedRequests: Int
    /// The most used models, by runs.
    let models: [AidenUsageModelRow]
    /// No figures yet, and some are on the way: the page draws its outline.
    let isPlaceholder: Bool
    /// At least one computer's figures are in the totals.
    let hasFigures: Bool

    /// `readings` must all hold figures for `window`; the model only ever
    /// passes the ones it asked for that span.
    static func make(_ readings: [AidenUsageHostReading], window: AidenUsageWindow = .last30Days) -> AidenUsageOverview {
        let readings = AidenUsageHostReading.currentMonthOnly(readings, window: window)
        let summaries = readings.filter(\.isCounted).compactMap(\.summary)
        let days = AidenUsagePresentation.dayTotals(merging: summaries, count: dayCount(for: window, summaries: summaries))
        // A saved summary that ended before the window adds nothing to it. Runs
        // aren't kept per model per day, so one that reaches in counts whole.
        let inWindow = days.first.map { first in summaries.filter { $0.endDate >= first.date } } ?? summaries
        let totalTokens = days.isEmpty
            ? summaries.reduce(0) { $0 + $1.totals.tokens.total }
            : days.reduce(0) { $0 + $1.tokens }
        let totalRequests = inWindow.reduce(0) { $0 + $1.totals.requests }

        var requestsByModel: [String: (model: AidenUsageModel, requests: Int)] = [:]
        for model in inWindow.flatMap(\.models) {
            let previous = requestsByModel[model.id]
            requestsByModel[model.id] = (previous?.model ?? model, (previous?.requests ?? 0) + model.requests)
        }
        let top = requestsByModel.values
            .filter { $0.requests > 0 }
            .sorted { ($0.requests, $1.model.modelLabel) > ($1.requests, $0.model.modelLabel) }
            .prefix(topModelCount)
        let sharedNames = Dictionary(grouping: top, by: \.model.modelLabel).filter { $0.value.count > 1 }
        let models = top.map { entry in
            AidenUsageModelRow(
                id: entry.model.id,
                label: entry.model.modelLabel,
                detail: sharedNames[entry.model.modelLabel] == nil ? nil : Self.place(of: entry.model),
                requests: entry.requests
            )
        }

        return AidenUsageOverview(
            window: window,
            totalTokens: totalTokens,
            totalRequests: totalRequests,
            days: days,
            hostedCostUsd: inWindow.reduce(0) { $0 + $1.totals.hostedCostUsd },
            unpricedHostedRequests: inWindow.reduce(0) { $0 + $1.totals.unpricedHostedRequests },
            models: models,
            isPlaceholder: summaries.isEmpty && readings.contains { $0.phase == .loading },
            hasFigures: !summaries.isEmpty
        )
    }

    /// Where a model ran, to tell apart two rows with one name.
    private static func place(of model: AidenUsageModel) -> String {
        model.local ? String(localized: "\(model.providerLabel) · Local") : model.providerLabel
    }

    /// What VoiceOver reads for the day bars: active days and the busiest one.
    var daysSummary: String {
        let active = days.filter { $0.tokens > 0 }
        guard let busiest = active.max(by: { $0.tokens < $1.tokens }) else {
            return window == .month
                ? String(localized: "No token activity this month")
                : String(localized: "No token activity in the last \(days.count) days")
        }
        let day = AidenUsagePresentation.spokenDay(busiest.date)
        return window == .month
            ? String(localized: "Active on \(active.count) of \(days.count) days this month; busiest \(day), \(busiest.tokens.formatted()) tokens")
            : String(localized: "Active on \(active.count) of the last \(days.count) days; busiest \(day), \(busiest.tokens.formatted()) tokens")
    }
}

extension AidenUsagePresentation {
    /// A token total as the page's large figure: 1.2M, 840K.
    static func compactTokenCount(_ value: Int, locale: Locale = .current) -> String {
        value.formatted(.number.notation(.compactName).locale(locale).precision(.fractionLength(0...1)))
    }

    /// A day key as it is spoken: "November 26", not its digits. A key that
    /// isn't a date stays as it is.
    static func spokenDay(_ key: String, locale: Locale = .current) -> String {
        guard let date = dayFormatter.date(from: key) else { return key }
        var style = Date.FormatStyle.dateTime.month(.wide).day().locale(locale)
        style.timeZone = TimeZone(secondsFromGMT: 0)!
        return date.formatted(style)
    }

    /// A moment's day where this phone is, as the computers write theirs.
    static func dayKey(for date: Date, in timeZone: TimeZone = .current) -> String {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = timeZone
        let day = calendar.dateComponents([.year, .month, .day], from: date)
        return String(format: "%04d-%02d-%02d", day.year ?? 0, day.month ?? 0, day.day ?? 0)
    }

    /// The words under the first and the last day bar. A few bars fit only one.
    static func dayBarLabels(_ days: [AidenUsageDayTotal], today: String, locale: Locale = .current) -> (first: String?, last: String)? {
        guard let first = days.first, let last = days.last else { return nil }
        func label(_ key: String) -> String {
            guard let date = dayFormatter.date(from: key) else { return key }
            var style = Date.FormatStyle.dateTime.month(.abbreviated).day().locale(locale)
            style.timeZone = TimeZone(secondsFromGMT: 0)!
            return date.formatted(style)
        }
        return (days.count < 10 ? nil : label(first.date), last.date == today ? String(localized: "Today") : label(last.date))
    }

    /// `count` days ending on the newest end date among `summaries`, each day's
    /// tokens added up across them. Empty when there's nothing to place.
    static func dayTotals(merging summaries: [AidenUsageSummary], count: Int) -> [AidenUsageDayTotal] {
        let ends = summaries.compactMap { dayFormatter.date(from: $0.endDate) }
        guard let end = ends.max(), count > 0 else { return [] }
        var tokensByDate: [String: Int] = [:]
        for day in summaries.flatMap(\.days) {
            tokensByDate[day.date, default: 0] += day.tokens.total
        }
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(secondsFromGMT: 0)!
        return (0..<count).reversed().compactMap { offset in
            guard let date = calendar.date(byAdding: .day, value: -offset, to: end) else { return nil }
            let key = dayFormatter.string(from: date)
            return AidenUsageDayTotal(date: key, tokens: tokensByDate[key] ?? 0)
        }
    }
}

/// The last usage each computer gave this phone, kept while the app runs, so
/// a reopened page is filled at once and a computer that has since gone
/// offline still shows its last figures, marked as such.
/// Figures are kept per span, so a month is never shown as 30 days.
@MainActor
final class AidenUsageMemory {
    static let shared = AidenUsageMemory()

    private struct Key: Hashable {
        let instanceId: String
        let range: String
    }

    private var summaries: [Key: AidenUsageSummary] = [:]
    /// Whether each computer could give its month when last reached; kept so
    /// an offline computer's saved month still shows as one.
    private var monthSupport: [String: Bool] = [:]
    /// Computers that turned the month down this run.
    private var monthRefused: Set<String> = []
    /// Each computer's last spend by Bot, already named from its Bot list.
    private var botSpend: [String: [AidenUsageBotSpend]] = [:]

    init() {}

    func summary(for instanceId: String, range: String = AidenUsageWindow.last30Days.range) -> AidenUsageSummary? {
        summaries[Key(instanceId: instanceId, range: range)]
    }

    /// Kept under the span the summary says it covers.
    func remember(_ summary: AidenUsageSummary, for instanceId: String) {
        summaries[Key(instanceId: instanceId, range: summary.range)] = summary
    }

    func forget(_ instanceId: String) {
        summaries = summaries.filter { $0.key.instanceId != instanceId }
        botSpend[instanceId] = nil
    }

    /// Drops the figures of every computer no longer paired.
    func keepOnly(_ instanceIds: Set<String>) {
        summaries = summaries.filter { instanceIds.contains($0.key.instanceId) }
        monthSupport = monthSupport.filter { instanceIds.contains($0.key) }
        monthRefused.formIntersection(instanceIds)
        botSpend = botSpend.filter { instanceIds.contains($0.key) }
    }

    /// Whether the computer can give its month: false once it turned it down,
    /// else what its last `GET /server` said, nil when it's never been reached.
    func supportsMonth(_ instanceId: String) -> Bool? {
        monthRefused.contains(instanceId) ? false : monthSupport[instanceId]
    }

    func learnMonthSupport(_ supported: Bool, for instanceId: String) {
        monthSupport[instanceId] = supported
    }

    func refuseMonth(for instanceId: String) {
        monthRefused.insert(instanceId)
        summaries[Key(instanceId: instanceId, range: AidenUsageWindow.month.range)] = nil
    }

    func botSpend(for instanceId: String) -> [AidenUsageBotSpend]? { botSpend[instanceId] }

    func remember(botSpend rows: [AidenUsageBotSpend]?, for instanceId: String) {
        botSpend[instanceId] = rows
    }
}

/// Usage across the paired computers, or one of them. All computers asks each
/// reachable computer for its own usage and adds the answers up here, so no
/// computer ever sees another's figures.
@MainActor
@Observable
final class AidenUsageOverviewModel {
    private enum Request: Equatable {
        case loading, answered, failed

        init(_ phase: AidenKeyedRequest<RequestKey>.Phase) {
            self = switch phase {
            case .asking: .loading
            case .answered: .answered
            case .failed, .unsupported: .failed
            }
        }
    }

    /// One computer's figures for one span.
    private struct RequestKey: Hashable, Sendable {
        let instanceId: String
        let window: AidenUsageWindow
    }

    /// All computers, or one.
    private(set) var scope: AidenMachineFilter = .all
    /// Where each computer's figures stand, for the page: `asked` without its tokens.
    private var requests: [RequestKey: Request] = [:]
    /// Bumped by every change of figures, so the page redraws when memory does.
    private var revision = 0
    /// Bumped by Try again; part of `loadKey`, so the retry runs as the page's
    /// own load task and goes when the page does.
    private(set) var attempt = 0

    @ObservationIgnored private let coordinator: AidenRemoteCoordinator
    @ObservationIgnored private let memory: AidenUsageMemory
    @ObservationIgnored private let list: AidenNewWorkPicker
    @ObservationIgnored private var asked = AidenKeyedRequest<RequestKey>() {
        didSet {
            let shown = asked.phases.mapValues(Request.init)
            if shown != requests { requests = shown }
        }
    }
    /// Spend by Bot for the same computers.
    let byBot: AidenUsageBotSpendModel

    init(
        coordinator: AidenRemoteCoordinator,
        preferences: AidenMachinePreferencesStore? = nil,
        memory: AidenUsageMemory? = nil
    ) {
        self.coordinator = coordinator
        let memory = memory ?? .shared
        self.memory = memory
        list = AidenNewWorkPicker(coordinator: coordinator, kind: .reading, preferences: preferences)
        byBot = AidenUsageBotSpendModel(coordinator: coordinator, memory: memory)
    }

    /// Every paired computer the Inbox shows, offline ones included.
    var machines: [AidenNewWorkMachine] { list.machines }

    var showsScopePicker: Bool { machines.count > 1 }

    /// The computer the page is on, or nil for All computers. A computer that
    /// has since been unpaired falls back to All.
    var pickedMachine: AidenNewWorkMachine? {
        guard case .machine(let id) = scope else { return nil }
        return machines.first { $0.id == id }
    }

    func select(_ scope: AidenMachineFilter) {
        self.scope = scope
    }

    /// Asks again the computers that didn't answer, through the page's load task.
    func retry() {
        attempt += 1
    }

    /// True when a computer the page lists shares usage with this phone. The
    /// drawer's Usage row asks this, so it and the page agree on what there is.
    static func anyComputerSharesUsage(
        coordinator: AidenRemoteCoordinator,
        preferences: AidenMachinePreferencesStore? = nil
    ) -> Bool {
        AidenNewWorkPicker(coordinator: coordinator, kind: .reading, preferences: preferences).machines.contains {
            AidenHomeLoadPlan(installation: coordinator.hosts.connection(for: $0.id)?.installation).loadsUsage
        }
    }

    /// The computers in scope: the picked one, or every one listed.
    var scopedMachines: [AidenNewWorkMachine] { pickedMachine.map { [$0] } ?? machines }

    /// This month when every computer in scope that shares usage can give
    /// it, else the last 30 days, so the page never adds two spans together.
    var window: AidenUsageWindow {
        _ = revision
        let support = scopedMachines
            .filter { AidenHomeLoadPlan(installation: coordinator.hosts.connection(for: $0.id)?.installation).loadsUsage }
            .map { monthSupport(for: $0.id) }
        return .pick(support)
    }

    private func monthSupport(for instanceId: String) -> Bool? {
        if memory.supportsMonth(instanceId) == false { return false }
        let connection = coordinator.hosts.connection(for: instanceId)
        if connection?.connectionState == .connected, let live = AidenUsageWindow.supportsMonth(connection?.server) {
            return live
        }
        return memory.supportsMonth(instanceId)
    }

    /// The computers in scope, each with where its figures stand.
    var readings: [AidenUsageHostReading] {
        let window = window
        return AidenUsageHostReading.currentMonthOnly(scopedMachines.map { reading(for: $0, window: window) }, window: window)
    }

    var overview: AidenUsageOverview { .make(readings, window: window) }

    /// Spend by Bot for the computers in scope.
    var botSection: AidenUsageBotSection { byBot.section(for: scopedMachines) }

    /// True when no computer in scope shares usage with this phone.
    var nothingShared: Bool {
        let readings = readings
        return !readings.isEmpty && readings.allSatisfy { $0.phase == .notShared }
    }

    /// Changes whenever a computer in scope connects or drops, answers
    /// `GET /server` (which says what it can give), or on Try again, so the
    /// page loads again.
    var loadKey: [String] {
        scopedMachines.map { machine in
            let connection = coordinator.hosts.connection(for: machine.id)
            let connected = connection?.connectionState == .connected
            return "\(machine.id):\(connected):\(connection?.server != nil)"
        } + ["attempt:\(attempt)", "window:\(window.range)"]
    }

    private func reading(for machine: AidenNewWorkMachine, window: AidenUsageWindow) -> AidenUsageHostReading {
        let connection = coordinator.hosts.connection(for: machine.id)
        guard AidenHomeLoadPlan(installation: connection?.installation).loadsUsage else {
            return AidenUsageHostReading(label: machine.label, phase: .notShared, summary: nil)
        }
        let phase: AidenUsageHostReading.Phase = switch connection?.connectionState {
        case .connected:
            switch requests[RequestKey(instanceId: machine.id, window: window)] {
            case .answered: .answered
            case .failed: .failed
            case .loading, nil: .loading
            }
        case .connecting: .loading
        case .offline, .needsPairing, nil: .offline
        }
        return AidenUsageHostReading(
            label: machine.label,
            phase: phase,
            summary: memory.summary(for: machine.id, range: window.range)
        )
    }

    /// Hydrates cached disk usage snapshots for `targetWindow` before network
    /// fetches so cold launches render saved usage immediately with zero
    /// skeleton flash. Month snapshots saved in an earlier calendar month are
    /// skipped so last month's spend never renders as this month's.
    private func hydrateCachedSummaries(for targetWindow: AidenUsageWindow, now: Date = Date()) async {
        let snapshotCache = coordinator.readSnapshotCache
        var hydratedAny = false
        for machine in scopedMachines {
            guard let connection = coordinator.hosts.connection(for: machine.id),
                  AidenHomeLoadPlan(installation: connection.installation).loadsUsage,
                  memory.summary(for: machine.id, range: targetWindow.range) == nil else { continue }
            guard let cached = await snapshotCache.load(
                AidenUsageSummary.self,
                key: AidenReadSnapshotKey.usage(range: targetWindow.range),
                instanceId: machine.id,
                deviceId: connection.installation.deviceId
            ), cached.payload.range == targetWindow.range else { continue }
            if targetWindow == .month,
               !Calendar.current.isDate(cached.savedAt, equalTo: now, toGranularity: .month) {
                continue
            }
            memory.remember(cached.payload, for: machine.id)
            hydratedAny = true
        }
        if hydratedAny { revision += 1 }
    }

    /// Asks every reachable computer in scope that hasn't answered yet, all at
    /// once; `refresh` asks the ones that have, too. Figures already shown stay
    /// until the new ones land.
    func load(refresh: Bool = false) async {
        memory.keepOnly(Set(coordinator.hosts.ordered.map(\.instanceId)))
        let initialWindow = window
        await hydrateCachedSummaries(for: initialWindow)
        for machine in machines {
            let connection = coordinator.hosts.connection(for: machine.id)
            if connection?.connectionState == .connected, let supported = AidenUsageWindow.supportsMonth(connection?.server) {
                memory.learnMonthSupport(supported, for: machine.id)
            }
        }
        let window = window
        if window != initialWindow {
            await hydrateCachedSummaries(for: window)
        }
        var due: [String] = []
        for reading in readings where reading.phase != .notShared {
            let key = RequestKey(instanceId: reading.id, window: window)
            guard coordinator.hosts.connection(for: reading.id)?.connectionState == .connected else {
                // Asked again once it's back.
                asked.forget { $0 == key }
                continue
            }
            if refresh || asked.isDue(key) { due.append(reading.id) }
        }
        let spendDue = scopedMachines.map(\.id)
        async let spend: Void = byBot.load(spendDue, refresh: refresh)
        await withTaskGroup(of: Void.self) { group in
            for instanceId in due {
                group.addTask { await self.fetch(instanceId, window: window) }
            }
        }
        await spend
    }

    private func fetch(_ instanceId: String, window: AidenUsageWindow) async {
        let key = RequestKey(instanceId: instanceId, window: window)
        guard let owner = try? coordinator.ownerContext(for: instanceId) else {
            // Nothing to ask it through: settle it as not answering, so the
            // page doesn't wait on it.
            asked.settle(key, asked.begin(key), .failed)
            return
        }
        let token = begin(key)
        func isCurrent() -> Bool { asked.isCurrent(key, token) && coordinator.isLive(owner) }
        do {
            let summary = try await coordinator.remoteClient(for: owner).usage(range: window.range)
            guard isCurrent() else { return }
            // An answer for another span is never shown as this one.
            guard summary.range == window.range else {
                asked.settle(key, token, .failed)
                return
            }
            memory.remember(summary, for: instanceId)
            asked.settle(key, token, .answered)
            revision += 1
            coordinator.readSnapshotCache.enqueueSave(
                summary,
                key: AidenReadSnapshotKey.usage(range: window.range),
                instanceId: instanceId,
                deviceId: owner.deviceId
            )
        } catch let error where aidenIsCancellation(error) {
            if isCurrent() { asked.settle(key, token, .cancelled) }
        } catch {
            if await coordinator.handleCredentialRevocation(error, context: owner) {
                memory.forget(instanceId)
                asked.forget { $0.instanceId == instanceId }
                revision += 1
                return
            }
            guard isCurrent() else { return }
            if window == .month, AidenUsageWindow.refusesMonth(error) {
                // The page moves to 30 days, and its load task asks again.
                memory.refuseMonth(for: instanceId)
                asked.forget { $0 == key }
                revision += 1
                return
            }
            asked.settle(key, token, .failed)
        }
    }

    /// A computer answers one span at a time: asking for this one drops an
    /// answer on its way for another.
    private func begin(_ key: RequestKey) -> AidenKeyedRequest<RequestKey>.Token {
        var next = asked
        for (other, phase) in asked.phases where other != key && other.instanceId == key.instanceId {
            switch phase {
            case .asking(let token), .answered(refreshing: let token?): next.settle(other, token, .cancelled)
            case .answered(refreshing: nil), .failed, .unsupported: break
            }
        }
        let token = next.begin(key)
        asked = next
        return token
    }
}
