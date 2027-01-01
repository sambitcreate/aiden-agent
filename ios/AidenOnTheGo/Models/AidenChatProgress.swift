import Accessibility
import SwiftUI

/// Small pure presentation helpers keep the compact composer controls and
/// their tests independent from the network lifecycle.
enum AidenProgressPresentation {
    /// Snapshot revisions are authoritative within an epoch. Equal revisions
    /// are duplicates, so a late response cannot replace an already accepted
    /// snapshot even when it belongs to another turn.
    static func acceptsSnapshot(
        currentEpoch: String?,
        currentRevision: Int?,
        incomingEpoch: String,
        incomingRevision: Int
    ) -> Bool {
        guard let currentEpoch, let currentRevision else { return true }
        return currentEpoch != incomingEpoch || incomingRevision > currentRevision
    }

    static func visibleTasks(_ progress: AidenRemoteChatTaskProgress?) -> [AidenRemoteChatTask] {
        progress?.tasks.filter { $0.status != .deleted } ?? []
    }

    static func completedTaskCount(_ progress: AidenRemoteChatTaskProgress?) -> Int {
        visibleTasks(progress).filter { $0.status == .completed }.count
    }

    static func remainingTaskCount(_ progress: AidenRemoteChatTaskProgress?) -> Int {
        visibleTasks(progress).filter { $0.status != .completed }.count
    }

    static func showsTaskChip(_ progress: AidenRemoteChatTaskProgress?) -> Bool {
        remainingTaskCount(progress) > 0
    }

    static func transitionedToAllTasksCompleted(
        previous: AidenRemoteChatTaskProgress?,
        current: AidenRemoteChatTaskProgress?
    ) -> Bool {
        guard let previous,
              let current,
              previous.isAvailable,
              current.isAvailable,
              remainingTaskCount(previous) > 0,
              !visibleTasks(current).isEmpty else { return false }
        return remainingTaskCount(current) == 0
    }

    static func activeTask(_ progress: AidenRemoteChatTaskProgress?) -> AidenRemoteChatTask? {
        progress?.tasks.first { $0.status == .inProgress }
    }

    static func activeAgentCount(_ roster: AidenRemoteChatAgentRoster?) -> Int {
        roster?.agents.filter { !$0.state.isTerminal }.count ?? 0
    }

    static func showsAgentChip(_ roster: AidenRemoteChatAgentRoster?) -> Bool {
        guard let roster else { return false }
        if !roster.isAvailable {
            return roster.unavailableReason != .unsupported
        }
        // Retained earlier turns must remain inspectable rather than hiding
        // the surface entirely.
        return !roster.agents.isEmpty || !roster.previousTurns.isEmpty
    }

    static func agentGroups(
        _ roster: AidenRemoteChatAgentRoster?
    ) -> [(title: String, agents: [AidenRemoteChatAgent])] {
        guard let roster, roster.isAvailable else { return [] }
        let activeStates: Set<AidenRemoteChatAgentState> = [
            .queued, .starting, .running,
        ]
        let attentionStates: Set<AidenRemoteChatAgentState> = [.needsAttention]
        let active = roster.agents.filter { activeStates.contains($0.state) }
        let attention = roster.agents.filter { attentionStates.contains($0.state) }
        let finished = roster.agents.filter { !activeStates.contains($0.state) && !attentionStates.contains($0.state) }
        return [
            (String(localized: "Working"), active),
            (String(localized: "Needs attention"), attention),
            (String(localized: "Finished"), finished),
        ].filter { !$0.agents.isEmpty }
    }
}

/// Public roster navigation only: never resolves a private child transcript.
/// Scope is persisted alongside the path so restored IDs cannot cross turns,
/// installations, or a replacement pairing of the same installation.
struct AidenAgentNavigationScope: Equatable, Codable {
    let instanceId: String
    let deviceId: String
    let chatId: String
    let epoch: String
    let turnId: String?
}

struct AidenAgentNavigation: Equatable, Codable {
    private(set) var scope: AidenAgentNavigationScope
    private(set) var path: [String] = []

    init(scope: AidenAgentNavigationScope) {
        self.scope = scope
    }

    /// Rebuild the canonical ancestor chain for every entry point, including
    /// a child selected directly from the flat roster. A malformed cycle is
    /// inspectable as a single detail rather than an invented parent stack.
    static func ancestorPath(for agentId: String, in agents: [AidenRemoteChatAgent]) -> [String] {
        let byId = Dictionary(agents.map { ($0.agentId, $0) }, uniquingKeysWith: { first, _ in first })
        guard byId[agentId] != nil else { return [] }
        var result: [String] = []
        var visited = Set<String>()
        var cursor: String? = agentId
        while let id = cursor, let agent = byId[id] {
            guard visited.insert(id).inserted else { return [agentId] }
            result.append(id)
            cursor = agent.parentAgentId
        }
        // Keep the requested detail and its nearest ancestors; bound the
        // native stack independently of any server depth claim.
        return Array(result.prefix(16).reversed())
    }

    /// Reconcile the displayed roster; unrelated live turns must not reset history.
    static func reconciledPath(_ path: [String], from previous: AidenRemoteChatAgentRoster?,
                               to roster: AidenRemoteChatAgentRoster?) -> [String] {
        guard let previous, let roster,
              previous.chatId == roster.chatId, previous.epoch == roster.epoch,
              previous.turnId == roster.turnId else { return [] }
        let ids = Set(roster.agents.map(\.agentId))
        let surviving = path.prefix { ids.contains($0) }
        return surviving.last.map { ancestorPath(for: $0, in: roster.agents) } ?? []
    }

    static func children(of agentId: String, in agents: [AidenRemoteChatAgent]) -> [AidenRemoteChatAgent] {
        guard agents.contains(where: { $0.agentId == agentId }) else { return [] }
        return agents.filter { $0.parentAgentId == agentId && $0.agentId != agentId }
    }

    mutating func open(_ agentId: String, in agents: [AidenRemoteChatAgent]) {
        let next = Self.ancestorPath(for: agentId, in: agents)
        guard !next.isEmpty else { return }
        path = next
    }

    /// Returns false at the roster, where the sheet owner should dismiss.
    @discardableResult
    mutating func back() -> Bool {
        guard !path.isEmpty else { return false }
        path.removeLast()
        return true
    }

    mutating func reconcile(scope nextScope: AidenAgentNavigationScope, agents: [AidenRemoteChatAgent]) {
        guard scope == nextScope else {
            scope = nextScope
            path = []
            return
        }
        // A vanished intermediate detail removes its descendants from this
        // stack even when they still appear elsewhere in the latest roster.
        let ids = Set(agents.map(\.agentId))
        let survivingPrefix = path.prefix { ids.contains($0) }
        guard let target = survivingPrefix.last else {
            path = []
            return
        }
        path = Self.ancestorPath(for: target, in: agents)
    }
}

/// Where the person is in the delegated-agents sheet: one turn's roster, an
/// agent's detail stack, or unavailable after a connection/permission drop.
struct AidenAgentRosterNavigationMachine: Equatable, Sendable {
    enum State: Equatable, Sendable {
        case roster(turnID: String?)
        case detail(turnID: String?, path: [String])
        case unavailable
    }

    enum Event: Equatable, Sendable {
        case selectTurn(String?)
        case openAgent(String, agents: [AidenRemoteChatAgent])
        case pathChanged([String])
        case rosterUpdated(previous: AidenRemoteChatAgentRoster?, current: AidenRemoteChatAgentRoster?)
        case epochChanged
        case chatChanged
        case connectionChanged
        case readabilityChanged(Bool)
    }

    enum Effect: Equatable, Sendable {
        case loadTurn(String)
        case dismissSheet
    }

    private(set) var state: State

    init(isReadable: Bool = true) {
        state = isReadable ? .roster(turnID: nil) : .unavailable
    }

    var selectedTurnID: String? {
        switch state {
        case .roster(let turnID), .detail(let turnID, _): turnID
        case .unavailable: nil
        }
    }

    var path: [String] {
        switch state {
        case .detail(_, let path): path
        case .roster, .unavailable: []
        }
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (state, event) {
        case (.roster, .selectTurn(let turnID)), (.detail, .selectTurn(let turnID)):
            state = .roster(turnID: turnID)
            if let turnID, !turnID.isEmpty { return [.loadTurn(turnID)] }
            return []
        case (.unavailable, .selectTurn):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []

        case (.roster(let turnID), .openAgent(let id, let agents)),
             (.detail(let turnID, _), .openAgent(let id, let agents)):
            let next = AidenAgentNavigation.ancestorPath(for: id, in: agents)
            guard !next.isEmpty else { return [] }
            state = .detail(turnID: turnID, path: next)
            return []
        case (.unavailable, .openAgent):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []

        case (.roster(let turnID), .pathChanged(let next)), (.detail(let turnID, _), .pathChanged(let next)):
            state = next.isEmpty ? .roster(turnID: turnID) : .detail(turnID: turnID, path: next)
            return []
        case (.unavailable, .pathChanged):
            return []

        case (.detail(let turnID, let currentPath), .rosterUpdated(let previous, let current)):
            let reconciled = AidenAgentNavigation.reconciledPath(currentPath, from: previous, to: current)
            state = reconciled.isEmpty ? .roster(turnID: turnID) : .detail(turnID: turnID, path: reconciled)
            return []
        case (.roster, .rosterUpdated), (.unavailable, .rosterUpdated):
            return []

        case (.detail(let turnID, _), .epochChanged), (.detail(let turnID, _), .chatChanged):
            state = .roster(turnID: turnID)
            return []
        case (.roster, .epochChanged), (.unavailable, .epochChanged),
             (.roster, .chatChanged), (.unavailable, .chatChanged):
            return []

        case (_, .connectionChanged):
            state = .unavailable
            return [.dismissSheet]

        case (_, .readabilityChanged(false)):
            state = .unavailable
            return [.dismissSheet]
        case (.unavailable, .readabilityChanged(true)):
            state = .roster(turnID: nil)
            return []
        case (.roster, .readabilityChanged(true)), (.detail, .readabilityChanged(true)):
            return []
        }
    }
}

struct AidenChatProgressControls: View {
    @Environment(\.aidenPalette) private var palette

    let taskProgress: AidenRemoteChatTaskProgress?
    let agentRoster: AidenRemoteChatAgentRoster?
    let canReadTasks: Bool
    let canReadAgents: Bool
    let taskIsStale: Bool
    let agentIsStale: Bool
    /// True only while a run streams; the task line needs a working run.
    let isRunning: Bool
    let openTasks: () -> Void
    let openAgents: () -> Void

    var body: some View {
        Group {
            if (canReadTasks && taskProgress?.isAvailable == true
                && AidenProgressPresentation.showsTaskChip(taskProgress))
                || (canReadTasks && showsUnavailableTaskChip)
                || (canReadAgents && AidenProgressPresentation.showsAgentChip(agentRoster)) {
                HStack(spacing: 8) {
                    if canReadTasks, let statusLine = AidenRunStatusLine.text(taskProgress, isRunning: isRunning) {
                        // The task the run is on, as a line over the composer;
                        // Details opens the same sheet as the chip.
                        AidenRunStatusLineView(text: statusLine, isStale: taskIsStale, openDetails: openTasks)
                    } else if let taskProgress,
                       canReadTasks,
                       taskProgress.isAvailable,
                       AidenProgressPresentation.showsTaskChip(taskProgress) {
                        Button(action: openTasks) {
                            AidenProgressChipLabel(
                                systemImage: "checklist",
                                title: taskTitle(taskProgress),
                                stale: taskIsStale
                            )
                        }
                        .frame(minHeight: 44)
                        .contentShape(Rectangle())
                        .accessibilityLabel(Text(taskAccessibilityLabel(taskProgress)))
                        .accessibilityHint(Text("Opens task progress"))
                        .buttonStyle(.plain)
                    } else if showsUnavailableTaskChip {
                        // An unavailable projection keeps a reachable affordance
                        // so the sheet can explain why; unsupported servers stay
                        // hidden entirely.
                        Button(action: openTasks) {
                            AidenProgressChipLabel(
                                systemImage: "checklist",
                                title: String(localized: "Tasks unavailable"),
                                stale: taskIsStale
                            )
                        }
                        .frame(minHeight: 44)
                        .contentShape(Rectangle())
                        .accessibilityLabel(Text("Task progress unavailable"))
                        .accessibilityHint(Text("Opens task progress details"))
                        .buttonStyle(.plain)
                    }
                    if let agentRoster, canReadAgents, AidenProgressPresentation.showsAgentChip(agentRoster) {
                        Button(action: openAgents) {
                            AidenProgressChipLabel(
                                systemImage: "person.2",
                                title: agentTitle(agentRoster),
                                stale: agentIsStale
                            )
                        }
                        .frame(minHeight: 44)
                        .contentShape(Rectangle())
                        .accessibilityLabel(Text(agentAccessibilityLabel(agentRoster)))
                        .accessibilityHint(Text("Opens delegated agents"))
                        .buttonStyle(.plain)
                    }
                    Spacer(minLength: 0)
                }
                .padding(.horizontal, 4)
                .padding(.bottom, 6)
            }
        }
        .onChange(of: taskProgress) { previous, current in
            guard AidenProgressPresentation.transitionedToAllTasksCompleted(
                previous: previous,
                current: current
            ) else { return }
            AccessibilityNotification.Announcement(
                String(localized: "All tasks completed")
            ).post()
        }
    }

    private var showsUnavailableTaskChip: Bool {
        guard let taskProgress, !taskProgress.isAvailable else { return false }
        return taskProgress.unavailableReason != .unsupported
    }

    private func taskTitle(_ progress: AidenRemoteChatTaskProgress) -> String {
        if let active = AidenProgressPresentation.activeTask(progress) {
            let tasks = AidenProgressPresentation.visibleTasks(progress)
            let index = tasks.firstIndex(where: { $0.id == active.id }).map { $0 + 1 } ?? 1
            return String(localized: "Step \(index) of \(tasks.count) · \(active.activeForm ?? active.subject)")
        }
        return String(localized: "Tasks \(AidenProgressPresentation.completedTaskCount(progress))/\(AidenProgressPresentation.visibleTasks(progress).count)")
    }

    private func agentTitle(_ roster: AidenRemoteChatAgentRoster) -> String {
        if !roster.isAvailable {
            return String(localized: "Agents unavailable")
        }
        let active = AidenProgressPresentation.activeAgentCount(roster)
        if roster.agents.isEmpty, !roster.previousTurns.isEmpty {
            return String(localized: "Earlier agents")
        }
        return active > 0
            ? String(localized: "Agents \(active) active")
            : String(localized: "Agents \(roster.agents.count)")
    }

    private func taskAccessibilityLabel(_ progress: AidenRemoteChatTaskProgress) -> String {
        String(localized: "Task progress: \(AidenProgressPresentation.completedTaskCount(progress)) of \(AidenProgressPresentation.visibleTasks(progress).count) completed")
    }

    private func agentAccessibilityLabel(_ roster: AidenRemoteChatAgentRoster) -> String {
        if !roster.isAvailable {
            return String(localized: "Delegated-agent status unavailable")
        }
        if roster.agents.isEmpty, !roster.previousTurns.isEmpty {
            return String(localized: "Earlier delegated agents: \(roster.previousTurns.count) turns available")
        }
        return String(localized: "Delegated agents: \(AidenProgressPresentation.activeAgentCount(roster)) active, \(roster.agents.count) total")
    }
}

struct AidenProgressChipLabel: View {
    @Environment(\.aidenPalette) private var palette

    let systemImage: String
    let title: String
    let stale: Bool
    /// Deterministic chrome override for tests and hosted previews; nil
    /// follows the system Reduce Transparency setting.
    var reduceTransparency: Bool? = nil

    var body: some View {
        Label {
            HStack(spacing: 4) {
                Text(title)
                    .lineLimit(1)
                if stale {
                    Text("· Last known")
                        .foregroundStyle(palette.secondary)
                }
            }
        } icon: {
            Image(systemName: systemImage)
                .foregroundStyle(palette.accent)
        }
        .font(.caption.weight(.medium))
        .foregroundStyle(palette.foreground)
        .padding(.horizontal, 11)
        .padding(.vertical, 7)
        .aidenChromeGlass(
            isInteractive: true,
            in: Capsule(),
            reduceTransparency: reduceTransparency
        )
    }
}

enum AidenProgressSheet: String, Identifiable {
    case tasks
    case agents

    var id: String { rawValue }
}

struct AidenChatProgressSheet: View {
    @Environment(\.dismiss) private var dismiss
    @Environment(\.aidenPalette) private var palette

    let kind: AidenProgressSheet
    let model: AidenChatViewModel
    @State private var rosterNav = AidenAgentRosterNavigationMachine()
    @State private var isScrolledAwayFromTaskLatest = false

    private var agentPathBinding: Binding<[String]> {
        Binding(
            get: { rosterNav.path },
            set: { sendRoster(.pathChanged($0)) }
        )
    }

    var body: some View {
        NavigationStack(path: agentPathBinding) {
            Group {
                switch kind {
                case .tasks:
                    taskList
                case .agents:
                    agentList
                }
            }
            .navigationTitle(kind == .tasks ? "Task progress" : "Delegated agents")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                }
            }
        }
        .onChange(of: model.agentRoster(for: rosterNav.selectedTurnID)) { previous, roster in
            sendRoster(.rosterUpdated(previous: previous, current: roster))
        }
        .onChange(of: model.agentNavigationConnectionIdentity) { _, _ in
            sendRoster(.connectionChanged)
        }
        .onChange(of: model.agentRoster?.epoch) { _, _ in sendRoster(.epochChanged) }
        .onChange(of: model.chat.id) { _, _ in sendRoster(.chatChanged) }
        .onChange(of: model.canReadAgentRoster, initial: true) { _, readable in
            sendRoster(.readabilityChanged(readable))
        }
        .presentationDetents([.medium, .large])
        .presentationDragIndicator(.visible)
    }

    private func sendRoster(_ event: AidenAgentRosterNavigationMachine.Event) {
        for effect in rosterNav.handle(event) {
            switch effect {
            case .loadTurn(let turnID):
                Task { await model.loadAgentRoster(turnId: turnID) }
            case .dismissSheet:
                if kind == .agents { dismiss() }
            }
        }
    }

    @ViewBuilder
    private var taskList: some View {
        if !model.canReadTaskProgress {
            AidenProgressUnavailableView(text: "Task progress is unavailable for this connection.")
        } else if let progress = model.taskProgress, progress.isAvailable {
            let tasks = AidenProgressPresentation.visibleTasks(progress)
            ScrollViewReader { proxy in
                List {
                    Section {
                        ForEach(tasks) { task in
                            AidenTaskProgressRow(task: task)
                                .id(task.id)
                        }
                    } header: {
                        Text("\(AidenProgressPresentation.completedTaskCount(progress)) of \(tasks.count) completed")
                    } footer: {
                        if model.isTaskProgressStale {
                            Text("Last known progress")
                        }
                    }
                }
                .listStyle(.insetGrouped)
                .defaultScrollAnchor(AidenChatScrollPolicy.initialTranscriptAnchor, for: .initialOffset)
                .defaultScrollAnchor(
                    AidenChatScrollPolicy.sizeChangeAnchor(shouldFollowLatest: !isScrolledAwayFromTaskLatest),
                    for: .sizeChanges
                )
                .onScrollGeometryChange(for: AidenScrollFollowGeometry.self) { geometry in
                    AidenScrollFollowGeometry(
                        isAwayFromLatest: aidenChatIsScrolledAwayFromLatest(
                            contentOffsetY: geometry.contentOffset.y,
                            containerHeight: geometry.containerSize.height,
                            contentHeight: geometry.contentSize.height,
                            bottomInset: geometry.contentInsets.bottom
                        ),
                        contentHeight: geometry.contentSize.height
                    )
                } action: { previous, next in
                    isScrolledAwayFromTaskLatest = AidenChatScrollPolicy.shouldTreatAsScrolledAway(
                        wasScrolledAway: isScrolledAwayFromTaskLatest,
                        isAwayFromLatest: next.isAwayFromLatest,
                        contentGrew: next.contentHeight > previous.contentHeight
                    )
                }
                .onAppear {
                    if let anchorID = AidenChatScrollPolicy.taskListAnchorID(tasks) {
                        proxy.scrollTo(anchorID, anchor: .bottom)
                    }
                    isScrolledAwayFromTaskLatest = false
                }
                .onChange(of: AidenChatScrollPolicy.taskListFollowKey(tasks)) { _, _ in
                    guard AidenChatScrollPolicy.shouldPinTaskListAfterGrowth(wasFollowingLatest: !isScrolledAwayFromTaskLatest) else {
                        return
                    }
                    if let anchorID = AidenChatScrollPolicy.taskListAnchorID(tasks) {
                        proxy.scrollTo(anchorID, anchor: .bottom)
                    }
                }
            }
        } else {
            AidenProgressUnavailableView(text: taskUnavailableMessage)
        }
    }

    private var taskUnavailableMessage: String {
        guard let reason = model.taskProgress?.unavailableReason else {
            return "Task progress is unavailable for this chat."
        }
        return taskUnavailableReason(reason)
    }

    private func taskUnavailableReason(_ reason: AidenRemoteChatTaskUnavailableReason) -> String {
        switch reason {
        case .storageNotEnabled:
            "Task tracking is turned off for this workspace."
        case .invalidSnapshot:
            "The computer could not read a valid task snapshot."
        case .unsupported:
            "Task tracking is unavailable on this Aiden Agent."
        }
    }

    private func rosterUnavailableMessage(_ roster: AidenRemoteChatAgentRoster?) -> String {
        if let reason = roster?.unavailableReason {
            switch reason {
            case .invalidSnapshot:
                return String(localized: "Agent progress is temporarily unavailable.")
            case .unsupported:
                return String(localized: "Delegated-agent status is unavailable on this Aiden Agent.")
            }
        }
        return roster?.previousTurns.isEmpty == false
            ? String(localized: "No delegated agents are available in this turn. Choose an earlier turn to inspect its roster.")
            : String(localized: "No delegated agents are available for this chat.")
    }

    @ViewBuilder
    private var agentList: some View {
        if !model.canReadAgentRoster {
            AidenProgressUnavailableView(text: "Delegated-agent status is unavailable for this connection.")
        } else {
            let roster = model.agentRoster(for: rosterNav.selectedTurnID)
            VStack(spacing: 0) {
                Text(model.canInterruptAgents
                    ? "Live status from the computer. You can stop a running agent; private child transcripts stay on the computer."
                    : "Read-only status from the computer. Private child transcripts stay on the computer.")
                    .font(.caption)
                    .foregroundStyle(palette.secondary)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal)
                    .padding(.top, 10)
                if model.availableAgentTurnIds.count > 1 {
                    Picker("Turn", selection: Binding(
                        get: { rosterNav.selectedTurnID ?? model.currentAgentTurnId ?? "" },
                        set: { value in
                            sendRoster(.selectTurn(value.isEmpty ? nil : value))
                        }
                    )) {
                        Text("Most recent turn").tag(model.currentAgentTurnId ?? "")
                        ForEach(model.availableAgentTurnIds.filter { $0 != model.currentAgentTurnId }, id: \.self) { turnId in
                            Text(model.turnLabel(turnId)).tag(turnId)
                        }
                    }
                    .pickerStyle(.menu)
                    .padding(.horizontal)
                    .padding(.vertical, 8)
                    .accessibilityHint(Text("Choose a turn to view its agent roster"))
                }
                if let roster, roster.isAvailable, !roster.agents.isEmpty {
                    List {
                        ForEach(AidenProgressPresentation.agentGroups(roster), id: \.title) { group in
                            Section(group.title) {
                                ForEach(group.agents) { agent in
                                    Button {
                                        sendRoster(.openAgent(agent.agentId, agents: roster.agents))
                                    } label: {
                                        AidenAgentRosterRow(agent: agent)
                                    }
                                }
                            }
                        }
                    }
                    .listStyle(.insetGrouped)
                    .navigationDestination(for: String.self) { agentId in
                        if let agent = roster.agents.first(where: { $0.agentId == agentId }) {
                            AidenAgentDetailView(model: model, agent: agent, agents: roster.agents) { id in
                                sendRoster(.openAgent(id, agents: roster.agents))
                            }
                        } else {
                            AidenProgressUnavailableView(text: "This agent is no longer in the selected roster.")
                        }
                    }
                } else {
                    AidenProgressUnavailableView(text: rosterUnavailableMessage(roster))
                }
            }
        }
    }
}

private struct AidenTaskProgressRow: View {
    @Environment(\.aidenPalette) private var palette
    let task: AidenRemoteChatTask

    var body: some View {
        HStack(alignment: .top, spacing: 12) {
            Image(systemName: iconName)
                .foregroundStyle(iconColor)
                .frame(width: 20)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 3) {
                Text(task.subject)
                    .font(.body)
                if let activeForm = task.activeForm, task.status == .inProgress {
                    Text(activeForm)
                        .font(.caption)
                        .foregroundStyle(palette.secondary)
                }
                if let blockedBy = task.blockedBy, !blockedBy.isEmpty {
                    Text(String(localized: "Blocked by step \(blockedBy.map(String.init).joined(separator: ", "))"))
                        .font(.caption)
                        .foregroundStyle(palette.warning)
                }
                Text(statusLabel)
                    .font(.caption.weight(.medium))
                    .foregroundStyle(palette.secondary)
            }
        }
        .accessibilityElement(children: .combine)
        .accessibilityLabel(Text("\(task.subject), \(statusLabel)"))
    }

    private var statusLabel: String {
        switch task.status {
        case .pending: "Pending"
        case .inProgress: "In progress"
        case .completed: "Completed"
        case .deleted: "Deleted"
        }
    }

    private var iconName: String {
        switch task.status {
        case .pending: "circle"
        case .inProgress: "circle.dotted"
        case .completed: "checkmark.circle.fill"
        case .deleted: "minus.circle"
        }
    }

    private var iconColor: Color {
        switch task.status {
        case .pending: palette.secondary
        case .inProgress: palette.accent
        case .completed: palette.success
        case .deleted: palette.secondary
        }
    }
}

private struct AidenAgentRosterRow: View {
    @Environment(\.aidenPalette) private var palette
    let agent: AidenRemoteChatAgent

    var body: some View {
        HStack(alignment: .top, spacing: 12) {
            Image(systemName: iconName)
                .foregroundStyle(statusColor)
                .frame(width: 20)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 3) {
                Text(agent.label)
                    .font(.body.weight(.medium))
                Text(agent.taskPreview)
                    .font(.caption)
                    .foregroundStyle(palette.secondary)
                    .lineLimit(2)
                HStack(spacing: 6) {
                    Text(stateLabel)
                    if let activity = agent.activity {
                        Text("·")
                        Text(activity)
                    }
                }
                .font(.caption)
                .foregroundStyle(palette.secondary)
            }
        }
        .accessibilityElement(children: .combine)
        .accessibilityLabel(Text("\(agent.label), \(stateLabel)"))
        .accessibilityHint(Text("Opens agent details"))
    }

    private var stateLabel: String {
        switch agent.state {
        case .queued: "Queued"
        case .starting: "Starting"
        case .running: "Running"
        case .needsAttention: "Needs attention"
        case .completed: "Completed"
        case .failed: "Failed"
        case .timedOut: "Timed out"
        case .interrupted: "Interrupted"
        case .stopped: "Stopped"
        case .unknown: "Unknown"
        }
    }

    private var iconName: String {
        switch agent.state {
        case .queued: "clock"
        case .starting, .running: "person.crop.circle"
        case .needsAttention: "exclamationmark.circle"
        case .completed: "checkmark.circle"
        case .failed: "xmark.circle"
        case .timedOut: "clock.badge.exclamationmark"
        case .interrupted, .stopped: "stop.circle"
        case .unknown: "questionmark.circle"
        }
    }

    private var statusColor: Color {
        switch agent.state {
        case .running, .starting, .queued: palette.accent
        case .needsAttention, .failed, .timedOut: palette.warning
        case .completed: palette.success
        case .interrupted, .stopped, .unknown: palette.secondary
        }
    }
}

private struct AidenAgentDetailView: View {
    @Environment(\.aidenPalette) private var palette
    let model: AidenChatViewModel
    let agent: AidenRemoteChatAgent
    let agents: [AidenRemoteChatAgent]
    let openAgent: (String) -> Void
    @State private var confirmsStop = false

    var body: some View {
        List {
            if let parent = agents.first(where: { $0.agentId == agent.parentAgentId }) {
                Section {
                    Button { openAgent(parent.agentId) } label: {
                        Label("Started by \(parent.label)", systemImage: "arrow.turn.up.left")
                    }
                    .accessibilityLabel(Text("Open parent agent \(parent.label)"))
                }
            }
            let children = AidenAgentNavigation.children(of: agent.agentId, in: agents)
            if !children.isEmpty {
                Section("Sub-agents") {
                    ForEach(children) { child in
                        Button { openAgent(child.agentId) } label: {
                            AidenAgentRosterRow(agent: child)
                        }
                        .accessibilityHint(Text("Sub-agent of \(agent.label)"))
                    }
                }
            }

            if model.canInterrupt(agent) || model.interruptingAgentIds.contains(agent.agentId) {
                Section {
                    Button(role: .destructive) {
                        confirmsStop = true
                    } label: {
                        HStack {
                            Label("Stop agent", systemImage: "stop.circle")
                            if model.interruptingAgentIds.contains(agent.agentId) {
                                Spacer()
                                ProgressView()
                                    .accessibilityLabel(Text("Stopping"))
                            }
                        }
                    }
                    .disabled(!model.canInterrupt(agent))
                    .accessibilityHint(Text("Asks the computer to stop this delegated agent. The rest of the run continues."))
                } footer: {
                    Text("The computer stops only this agent. The main run and other agents keep going.")
                }
            }
            Section("Assignment") {
                LabeledContent("Role", value: roleLabel)
                LabeledContent("Status", value: stateLabel)
                LabeledContent("Task", value: agent.taskPreview)
                if let activity = agent.activity {
                    LabeledContent("Activity", value: activity)
                }
            }
            Section("Run") {
                LabeledContent("Started", value: agent.startedAt.date.formatted(date: .abbreviated, time: .shortened))
                LabeledContent("Updated", value: agent.updatedAt.date.formatted(date: .abbreviated, time: .shortened))
                if let finishedAt = agent.finishedAt {
                    LabeledContent("Finished", value: finishedAt.date.formatted(date: .abbreviated, time: .shortened))
                }
                LabeledContent("Model", value: agent.modelId)
                LabeledContent("Depth", value: String(agent.depth))
            }
            Section("Usage") {
                LabeledContent("Turns", value: String(agent.turns))
                LabeledContent("Tools", value: String(agent.tools))
                LabeledContent("Tokens", value: String(agent.tokens))
            }
            if let milestones = agent.milestones, !milestones.isEmpty {
                Section("Milestones") {
                    Text(milestones.map { $0.rawValue.capitalized }.joined(separator: " · "))
                }
            }
            if let notices = agent.notices, !notices.isEmpty {
                Section("Notices") {
                    Text(notices.map { $0.rawValue.replacingOccurrences(of: "_", with: " ").capitalized }.joined(separator: " · "))
                        .foregroundStyle(palette.warning)
                }
            }
            // Raw error/warning strings can carry private child-run text; like
            // Android, they are decoded for contract tolerance but never shown.
        }
        .listStyle(.insetGrouped)
        .navigationTitle(agent.label)
        .navigationBarTitleDisplayMode(.inline)
        .confirmationDialog(
            Text("Stop \(agent.label)?"),
            isPresented: $confirmsStop,
            titleVisibility: .visible
        ) {
            Button("Stop agent", role: .destructive) {
                let target = agent
                Task { await model.interruptAgent(target) }
            }
            Button("Keep running", role: .cancel) {}
        } message: {
            Text("The computer stops this delegated agent. You cannot resume it from here.")
        }
    }

    private var roleLabel: String { agent.role.rawValue.capitalized }

    private var stateLabel: String {
        agent.state.rawValue.replacingOccurrences(of: "_", with: " ").capitalized
    }
}

private struct AidenProgressUnavailableView: View {
    @Environment(\.aidenPalette) private var palette
    let text: String

    var body: some View {
        ContentUnavailableView {
            Label("Progress unavailable", systemImage: "chart.bar.xaxis")
        } description: {
            Text(text)
        }
        .foregroundStyle(palette.secondary)
    }
}
