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

    /// The tokens of the days on the heatmap, so the figure and the grid
    /// always cover the same 30 days.
    let totalTokens: Int
    /// The runs of every summary that reaches into those days.
    let totalRequests: Int
    /// The last 30 days, oldest first, ending on the newest day any computer reported.
    let days: [AidenUsageHeatmapDay]
    /// The most used models, by runs.
    let models: [AidenUsageModelRow]
    /// No figures yet, and some are on the way: the page draws its outline.
    let isPlaceholder: Bool
    /// At least one computer's figures are in the totals.
    let hasFigures: Bool

    static func make(_ readings: [AidenUsageHostReading]) -> AidenUsageOverview {
        let summaries = readings.filter(\.isCounted).compactMap(\.summary)
        let days = AidenUsagePresentation.heatmapDays(merging: summaries, count: dayCount)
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
            totalTokens: totalTokens,
            totalRequests: totalRequests,
            days: days,
            models: models,
            isPlaceholder: summaries.isEmpty && readings.contains { $0.phase == .loading },
            hasFigures: !summaries.isEmpty
        )
    }

    /// Where a model ran, to tell apart two rows with one name.
    private static func place(of model: AidenUsageModel) -> String {
        model.local ? String(localized: "\(model.providerLabel) · Local") : model.providerLabel
    }

    /// What VoiceOver reads for the heatmap: active days and the busiest one.
    var heatmapSummary: String {
        let active = days.filter { $0.tokens > 0 }
        guard let busiest = active.max(by: { $0.tokens < $1.tokens }) else {
            return String(localized: "No token activity in the last \(days.count) days")
        }
        let day = AidenUsagePresentation.spokenDay(busiest.date)
        return String(localized: "Active on \(active.count) of the last \(days.count) days; busiest \(day), \(busiest.tokens.formatted()) tokens")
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

    /// `count` days ending on the newest end date among `summaries`, each day's
    /// tokens added up across them. Empty when there's nothing to place.
    static func heatmapDays(merging summaries: [AidenUsageSummary], count: Int) -> [AidenUsageHeatmapDay] {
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
            return AidenUsageHeatmapDay(date: key, tokens: tokensByDate[key] ?? 0)
        }
    }
}

/// The last usage each computer gave this phone, kept while the app runs, so
/// a reopened page is filled at once and a computer that has since gone
/// offline still shows its last figures, marked as such.
@MainActor
final class AidenUsageMemory {
    static let shared = AidenUsageMemory()

    private var summaries: [String: AidenUsageSummary] = [:]

    init() {}

    func summary(for instanceId: String) -> AidenUsageSummary? { summaries[instanceId] }

    func remember(_ summary: AidenUsageSummary, for instanceId: String) {
        summaries[instanceId] = summary
    }

    func forget(_ instanceId: String) {
        summaries[instanceId] = nil
    }

    /// Drops the figures of every computer no longer paired.
    func keepOnly(_ instanceIds: Set<String>) {
        summaries = summaries.filter { instanceIds.contains($0.key) }
    }
}

/// Usage across the paired computers, or one of them. All computers asks each
/// reachable computer for its own usage and adds the answers up here, so no
/// computer ever sees another's figures.
@MainActor
@Observable
final class AidenUsageOverviewModel {
    private enum Request: Equatable { case loading, answered, failed }

    /// All computers, or one.
    private(set) var scope: AidenMachineFilter = .all
    private var requests: [String: Request] = [:]
    /// Bumped by every change of figures, so the page redraws when memory does.
    private var revision = 0
    /// Bumped by Try again; part of `loadKey`, so the retry runs as the page's
    /// own load task and goes when the page does.
    private(set) var attempt = 0

    @ObservationIgnored private let coordinator: AidenRemoteCoordinator
    @ObservationIgnored private let memory: AidenUsageMemory
    @ObservationIgnored private let list: AidenNewWorkPicker
    /// The newest request to each computer; an older answer that lands late is dropped.
    @ObservationIgnored private var sequence: [String: Int] = [:]

    init(
        coordinator: AidenRemoteCoordinator,
        preferences: AidenMachinePreferencesStore? = nil,
        memory: AidenUsageMemory? = nil
    ) {
        self.coordinator = coordinator
        self.memory = memory ?? .shared
        list = AidenNewWorkPicker(coordinator: coordinator, kind: .reading, preferences: preferences)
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

    /// The computers in scope, each with where its figures stand.
    var readings: [AidenUsageHostReading] {
        _ = revision
        let scoped = pickedMachine.map { [$0] } ?? machines
        return scoped.map(reading(for:))
    }

    var overview: AidenUsageOverview { .make(readings) }

    /// True when no computer in scope shares usage with this phone.
    var nothingShared: Bool {
        let readings = readings
        return !readings.isEmpty && readings.allSatisfy { $0.phase == .notShared }
    }

    /// Changes whenever a computer in scope connects or drops, or on Try
    /// again, so the page loads again.
    var loadKey: [String] {
        (pickedMachine.map { [$0] } ?? machines).map { machine in
            let connected = coordinator.hosts.connection(for: machine.id)?.connectionState == .connected
            return "\(machine.id):\(connected)"
        } + ["attempt:\(attempt)"]
    }

    private func reading(for machine: AidenNewWorkMachine) -> AidenUsageHostReading {
        let connection = coordinator.hosts.connection(for: machine.id)
        guard AidenHomeLoadPlan(installation: connection?.installation).loadsUsage else {
            return AidenUsageHostReading(label: machine.label, phase: .notShared, summary: nil)
        }
        let phase: AidenUsageHostReading.Phase = switch connection?.connectionState {
        case .connected:
            switch requests[machine.id] {
            case .answered: .answered
            case .failed: .failed
            case .loading, nil: .loading
            }
        case .connecting: .loading
        case .offline, .needsPairing, nil: .offline
        }
        return AidenUsageHostReading(label: machine.label, phase: phase, summary: memory.summary(for: machine.id))
    }

    /// Asks every reachable computer in scope that hasn't answered yet, all at
    /// once; `refresh` asks the ones that have, too. Figures already shown stay
    /// until the new ones land.
    func load(refresh: Bool = false) async {
        memory.keepOnly(Set(coordinator.hosts.ordered.map(\.instanceId)))
        var due: [String] = []
        for reading in readings where reading.phase != .notShared {
            guard coordinator.hosts.connection(for: reading.id)?.connectionState == .connected else {
                // Asked again once it's back.
                requests[reading.id] = nil
                continue
            }
            if refresh || requests[reading.id] != .answered { due.append(reading.id) }
        }
        await withTaskGroup(of: Void.self) { group in
            for instanceId in due {
                group.addTask { await self.fetch(instanceId) }
            }
        }
    }

    private func fetch(_ instanceId: String) async {
        guard let owner = try? coordinator.ownerContext(for: instanceId) else {
            // Nothing to ask it through: settle it as not answering, so the
            // page doesn't wait on it.
            requests[instanceId] = .failed
            return
        }
        let number = (sequence[instanceId] ?? 0) + 1
        sequence[instanceId] = number
        if requests[instanceId] != .answered { requests[instanceId] = .loading }
        func isCurrent() -> Bool { sequence[instanceId] == number && coordinator.isLive(owner) }
        do {
            let summary = try await coordinator.remoteClient(for: owner).usage()
            guard isCurrent() else { return }
            memory.remember(summary, for: instanceId)
            requests[instanceId] = .answered
            revision += 1
        } catch let error where aidenIsCancellation(error) {
            if isCurrent(), requests[instanceId] == .loading { requests[instanceId] = nil }
        } catch {
            if await coordinator.handleCredentialRevocation(error, context: owner) {
                memory.forget(instanceId)
                requests[instanceId] = nil
                revision += 1
                return
            }
            guard isCurrent() else { return }
            requests[instanceId] = .failed
        }
    }
}
