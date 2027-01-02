import Foundation

/// One Bot's spend this spending month on one computer, named from that
/// computer's Bot list.
struct AidenUsageBotSpend: Codable, Equatable, Sendable {
    let botId: String
    let name: String
    let avatar: AidenBotSemanticAvatar
    let spentUsd: Double
    let limitUsd: Double?
    /// When the computer's spending month began: the first of the month unless
    /// the person moved its start day.
    let periodStart: Date

    /// Joins `GET /spending/bots` with the computer's Bot list. A row whose
    /// Bot isn't on the list has no name to show and is left out; the rest
    /// keep the Mac's order. (The host lists only Bots that spent, and the
    /// decoder refuses a row without spend.)
    static func named(_ spending: AidenBotSpendingList, bots: [AidenBotSummary]) -> [AidenUsageBotSpend] {
        let byId = Dictionary(bots.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        return spending.bots.compactMap { row in
            guard let bot = byId[row.botId] else { return nil }
            return AidenUsageBotSpend(
                botId: row.botId,
                name: bot.name,
                avatar: bot.avatar.semantic,
                spentUsd: row.spentUsd,
                limitUsd: row.limitUsd,
                periodStart: row.periodStart
            )
        }
    }
}

/// A By Bot row on the Usage page.
struct AidenUsageBotRow: Identifiable, Equatable {
    let id: String
    let name: String
    let avatar: AidenBotSemanticAvatar
    let spentUsd: Double
    let limitUsd: Double?
    /// When its computer's spending month began.
    let periodStart: Date
    /// The computer the Bot is on, given when Bots from more than one show.
    let machine: String?
    /// Its computer can't answer this time, so this is the last spend it gave.
    let isSaved: Bool

    func amount(locale: Locale = .current) -> String {
        spentUsd.formatted(.currency(code: "USD").locale(locale))
    }

    /// The line under the name: the computer, the limit, and whether the
    /// amount is a saved one.
    func detail(locale: Locale = .current) -> String? {
        var parts: [String] = []
        if let machine { parts.append(machine) }
        if let limitUsd {
            parts.append(String(localized: "\(limitUsd.formatted(.currency(code: "USD").locale(locale))) limit"))
        }
        if isSaved { parts.append(String(localized: "Last saved")) }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }
}

/// What the By Bot section shows.
enum AidenUsageBotSection: Equatable {
    /// No computer in scope gives spend by Bot, or no Bot spent anything.
    case hidden
    /// A computer that gives it is still answering and none has yet.
    case loading
    case rows([AidenUsageBotRow])

    /// Each computer's spend, most spent first across them all. Computers are
    /// named on the rows only when more than one has Bots that spent.
    static func make(
        _ spend: [(label: AidenMachineLabel, rows: [AidenUsageBotSpend], isSaved: Bool)],
        isLoading: Bool
    ) -> AidenUsageBotSection {
        let spending = spend.filter { !$0.rows.isEmpty }
        guard !spending.isEmpty else { return isLoading ? .loading : .hidden }
        let namesMachines = spending.count > 1
        let rows = spending.flatMap { host in
            host.rows.map { row in
                AidenUsageBotRow(
                    id: "\(host.label.instanceId)/\(row.botId)",
                    name: row.name,
                    avatar: row.avatar,
                    spentUsd: row.spentUsd,
                    limitUsd: row.limitUsd,
                    periodStart: row.periodStart,
                    machine: namesMachines ? host.label.name : nil,
                    isSaved: host.isSaved
                )
            }
        }
        return .rows(rows.sorted { ($0.spentUsd, $1.name) > ($1.spentUsd, $0.name) })
    }

    /// The section's footer, naming the span the amounts cover. A spending
    /// month that starts on the first is this month, as the page's hero; one
    /// the person moved says the day it began, so the two figures never read
    /// as one span when they aren't.
    static func footer(
        for rows: [AidenUsageBotRow],
        calendar: Calendar = .current,
        locale: Locale = .current
    ) -> String {
        let starts = Set(rows.map { calendar.startOfDay(for: $0.periodStart) })
        if starts.allSatisfy({ calendar.component(.day, from: $0) == 1 }) {
            return String(localized: "Each Bot’s spend this month.")
        }
        guard starts.count == 1, let start = starts.first else {
            return String(localized: "Each Bot’s spend since its computer’s spending month began.")
        }
        var style = Date.FormatStyle.dateTime.month(.abbreviated).day().locale(locale)
        style.timeZone = calendar.timeZone
        return String(localized: "Each Bot’s spend since \(start.formatted(style)).")
    }
}

/// Asks each computer in scope for this spending month's spend by Bot. Only a
/// computer that says it's the Aiden app (revision 71) and lets this phone
/// read Bots is asked: `aiden serve` and older hosts don't serve it, so the
/// section never waits on them. A computer that answers 404 anyway, or can't
/// name its Bots, adds nothing; one that is offline shows its last answer.
@MainActor
@Observable
final class AidenUsageBotSpendModel {
    private enum Request: Equatable {
        case loading, answered, failed, unsupported

        init(_ phase: AidenKeyedRequest<String>.Phase) {
            self = switch phase {
            case .asking: .loading
            case .answered: .answered
            case .failed: .failed
            case .unsupported: .unsupported
            }
        }
    }

    /// Where each computer stands, for the section: `asked` without its tokens.
    private var requests: [String: Request] = [:]
    /// Bumped when a computer's saved spend changes, so the section redraws.
    private var revision = 0

    @ObservationIgnored private let coordinator: AidenRemoteCoordinator
    @ObservationIgnored private let memory: AidenUsageMemory
    @ObservationIgnored private var asked = AidenKeyedRequest<String>() {
        didSet {
            let shown = asked.phases.mapValues(Request.init)
            if shown != requests { requests = shown }
        }
    }

    init(coordinator: AidenRemoteCoordinator, memory: AidenUsageMemory) {
        self.coordinator = coordinator
        self.memory = memory
    }

    /// True when this computer is expected to give spend by Bot; nil while
    /// it hasn't answered `GET /server` yet, so there's no telling.
    static func isOffered(_ connection: AidenHostConnection?) -> Bool? {
        guard let connection, connection.installation.hasNegotiatedAccess(to: .botRead) else { return false }
        guard let server = connection.server else { return nil }
        return server.host?.kind == .desktop
    }

    func section(for machines: [AidenNewWorkMachine]) -> AidenUsageBotSection {
        _ = revision
        var isLoading = false
        let spend = machines.compactMap { machine -> (label: AidenMachineLabel, rows: [AidenUsageBotSpend], isSaved: Bool)? in
            let connection = coordinator.hosts.connection(for: machine.id)
            let connected = connection?.connectionState == .connected
            let request = requests[machine.id]
            if connected, Self.isOffered(connection) == true, request == nil || request == .loading { isLoading = true }
            guard request != .unsupported, let rows = memory.botSpend(for: machine.id) else { return nil }
            return (machine.label, rows, !connected || request == .failed)
        }
        return .make(spend, isLoading: isLoading)
    }

    func load(_ instanceIds: [String], refresh: Bool) async {
        var due: [String] = []
        let snapshotCache = coordinator.readSnapshotCache
        var hydratedAny = false
        let now = Date()
        for instanceId in instanceIds {
            let connection = coordinator.hosts.connection(for: instanceId)
            if memory.botSpend(for: instanceId) == nil,
               let connection,
               connection.installation.hasNegotiatedAccess(to: .botRead),
               let cached = await snapshotCache.load(
                   [AidenUsageBotSpend].self,
                   key: AidenReadSnapshotKey.usageBotSpend,
                   instanceId: instanceId,
                   deviceId: connection.installation.deviceId
               ),
               Calendar.current.isDate(cached.savedAt, equalTo: now, toGranularity: .month) {
                memory.remember(botSpend: cached.payload, for: instanceId)
                hydratedAny = true
            }
            guard connection?.connectionState == .connected else {
                asked.forget { $0 == instanceId }
                continue
            }
            switch Self.isOffered(connection) {
            case nil:
                // Not known yet: its saved spend stays, and the page loads
                // again once `GET /server` answers (it's part of `loadKey`).
                asked.forget { $0 == instanceId }
                continue
            case false?:
                // Nothing to ask; a saved answer from before isn't kept.
                if memory.botSpend(for: instanceId) != nil {
                    memory.remember(botSpend: nil, for: instanceId)
                    revision += 1
                }
                asked.settle(instanceId, asked.begin(instanceId), .unsupported)
                continue
            case true?:
                break
            }
            // One still being asked is asked again: that request ends with the
            // load that made it, or stops counting when its computer drops.
            if refresh || asked.isDue(instanceId) { due.append(instanceId) }
        }
        if hydratedAny { revision += 1 }
        await withTaskGroup(of: Void.self) { group in
            for instanceId in due {
                group.addTask { await self.fetch(instanceId) }
            }
        }
    }

    private func fetch(_ instanceId: String) async {
        guard let owner = try? coordinator.ownerContext(for: instanceId),
              let client = try? coordinator.remoteClient(for: owner) else {
            asked.settle(instanceId, asked.begin(instanceId), .failed)
            return
        }
        let token = asked.begin(instanceId)
        func isCurrent() -> Bool { asked.isCurrent(instanceId, token) && coordinator.isLive(owner) }
        do {
            async let spendingRequest = client.botSpending()
            async let botsOutcome: Result<[AidenBotSummary], Error> = {
                do {
                    return .success(try await client.bots().bots)
                } catch {
                    return .failure(error)
                }
            }()
            let spending = try await spendingRequest
            let botsResult = await botsOutcome
            guard isCurrent() else { return }
            let bots: [AidenBotSummary]
            switch botsResult {
            case .success(let liveBots):
                bots = liveBots
            case .failure(let botsError):
                if aidenIsCancellation(botsError) { throw botsError }
                if await coordinator.handleCredentialRevocation(botsError, context: owner) {
                    memory.remember(botSpend: nil, for: instanceId)
                    asked.forget { $0 == instanceId }
                    revision += 1
                    return
                }
                if let cachedBots = await AidenBotCache.shared.load(
                    instanceId: instanceId,
                    deviceId: owner.deviceId
                )?.list?.bots, (!cachedBots.isEmpty || spending.bots.isEmpty) {
                    bots = cachedBots
                } else {
                    throw botsError
                }
            }
            let named = AidenUsageBotSpend.named(spending, bots: bots)
            guard isCurrent() else { return }
            memory.remember(botSpend: named, for: instanceId)
            asked.settle(instanceId, token, .answered)
            revision += 1
            coordinator.readSnapshotCache.enqueueSave(
                named,
                key: AidenReadSnapshotKey.usageBotSpend,
                instanceId: instanceId,
                deviceId: owner.deviceId
            )
        } catch let error where aidenIsCancellation(error) {
            if isCurrent() { asked.settle(instanceId, token, .cancelled) }
        } catch {
            if await coordinator.handleCredentialRevocation(error, context: owner) {
                memory.remember(botSpend: nil, for: instanceId)
                asked.forget { $0 == instanceId }
                revision += 1
                return
            }
            guard isCurrent() else { return }
            if case AidenRemoteClientError.server(404, _)? = error as? AidenRemoteClientError {
                memory.remember(botSpend: nil, for: instanceId)
                asked.settle(instanceId, token, .unsupported)
                revision += 1
                return
            }
            asked.settle(instanceId, token, .failed)
        }
    }
}
