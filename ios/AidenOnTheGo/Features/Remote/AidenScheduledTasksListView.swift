import SwiftUI

/// What the Scheduled page shows under its title, worked out from the model
/// so the page only lays it out.
enum AidenScheduledListContent: Equatable {
    /// The paired phone may not read this computer's schedules.
    case noAccess
    /// Nothing cached yet and the first load is out: placeholder rows.
    case loading
    /// Loaded, and the computer has no tasks.
    case empty
    /// The tasks, by name.
    case tasks

    static func resolve(canRead: Bool, isLoading: Bool, taskCount: Int) -> Self {
        guard canRead else { return .noAccess }
        if taskCount > 0 { return .tasks }
        return isLoading ? .loading : .empty
    }
}

/// Scheduled: one card of tasks, each its name and its switch, or "Running"
/// or "Failed". A switch moves at once and saves in the background. A task
/// opens its page from its name; + writes one by hand.
struct AidenScheduledTasksView: View {
    @Environment(\.aidenPalette) private var palette
    @State private var model: AidenScheduledTasksModel
    /// The computer whose schedules show.
    @State private var picker: AidenNewWorkPicker
    private let coordinator: AidenRemoteCoordinator
    @State private var openTaskID: String?
    @State private var isCreating = false
    @State private var isShowingSettings = false

    /// How many placeholder rows a cold load shows.
    private static let placeholderRows = 4

    init(coordinator: AidenRemoteCoordinator) {
        self.coordinator = coordinator
        let picker = AidenNewWorkPicker(coordinator: coordinator, kind: .reading)
        _picker = State(initialValue: picker)
        _model = State(initialValue: AidenScheduledTasksModel(coordinator: coordinator, machine: picker.target))
    }

    private var content: AidenScheduledListContent {
        .resolve(canRead: model.canReadSchedules, isLoading: model.isLoading, taskCount: model.tasks.count)
    }

    private var canChange: Bool { model.canManageSchedules && model.isConnected }

    var body: some View {
        AidenLargeTitlePage("Scheduled") {
            if picker.showsPicker {
                AidenGroupedCard {
                    AidenNewWorkMachinePicker(picker: picker)
                        .padding(.horizontal, AidenSettingsTokens.rowHPadding)
                        .padding(.vertical, AidenSettingsTokens.rowVPadding)
                }
            }
            switch content {
            case .noAccess:
                ContentUnavailableView(
                    "Schedule access required",
                    systemImage: "lock.shield",
                    description: Text("Turn on schedule access for this phone in Aiden Agent on your computer to see its tasks.")
                )
            case .loading:
                AidenGroupedCard {
                    ForEach(0..<Self.placeholderRows, id: \.self) { index in
                        AidenScheduledTaskPlaceholderRow(nameWidth: [140, 168, 112, 150][index % 4])
                    }
                }
                .accessibilityElement(children: .ignore)
                .accessibilityLabel("Loading tasks")
            case .empty:
                ContentUnavailableView(
                    "No scheduled tasks",
                    systemImage: "calendar.badge.clock",
                    description: Text("Ask Aiden in any chat to set up work that runs on your computer.")
                )
            case .tasks:
                AidenSettingsSection(footer: footer) {
                    ForEach(model.tasksByName) { task in
                        AidenScheduledTaskRow(
                            task: task,
                            icon: nil,
                            enabled: model.pendingEnabled[task.id],
                            canToggle: canChange && !model.isMutating,
                            onOpen: { openTaskID = task.id },
                            onToggle: { value in Task { await model.setEnabled(task, value) } }
                        )
                    }
                }
                if model.canManageSchedules {
                    AidenGroupedCard {
                        AidenSettingsRow(title: "Schedule settings", accessory: .chevron, action: { isShowingSettings = true })
                        .disabled(!model.isConnected || model.isMutating)
                    }
                }
            }
        }
        .toolbar {
            ToolbarItem(placement: .primaryAction) {
                Button { isCreating = true } label: {
                    Label("New scheduled task", systemImage: "plus")
                }
                .disabled(!canChange || model.isMutating)
            }
        }
        .navigationDestination(item: $openTaskID) { id in
            AidenScheduledTaskDetailView(model: model, taskId: id)
        }
        .refreshable { await model.load() }
        .sheet(isPresented: $isCreating) {
            AidenScheduledTaskEditor(model: model, task: nil) { isCreating = false }
        }
        .sheet(isPresented: $isShowingSettings) {
            AidenScheduledSettingsView(model: model)
        }
        .alert("Scheduled tasks", isPresented: Binding(
            get: { model.presentedError != nil },
            set: { if !$0 { model.presentedError = nil } }
        )) { Button("OK") { model.presentedError = nil } } message: {
            Text(model.presentedError ?? "")
        }
        .task(id: picker.target) {
            if picker.target != model.machine {
                model.setHapticsActive(false)
                model = AidenScheduledTasksModel(coordinator: coordinator, machine: picker.target)
                model.setHapticsActive(true)
            }
            await model.load()
        }
        .onChange(of: model.canReadSchedules) { _, _ in
            Task { await model.reconcileAccess() }
        }
        .onChange(of: model.canWriteSchedules) { _, canWrite in
            if !canWrite {
                isCreating = false
                isShowingSettings = false
            }
            Task { await model.reconcileAccess() }
        }
        .onAppear { model.setHapticsActive(true) }
        .onDisappear { model.setHapticsActive(false) }
    }

    /// Why the switches can't be flipped, when they can't; otherwise the last outcome, if any.
    private var footer: LocalizedStringKey? {
        if !model.isConnected { return "Offline. The switches work again once the computer is back." }
        if !model.canWriteSchedules { return "View only. This phone can see the tasks but not change them." }
        if let message = model.outcomeMessage { return "\(message)" }
        return nil
    }
}

/// A task row's shape while the list loads: a name bar and a switch-sized pill.
private struct AidenScheduledTaskPlaceholderRow: View {
    let nameWidth: CGFloat
    @Environment(\.aidenPalette) private var palette
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        HStack(spacing: AidenSpacing.m) {
            AidenBotSkeletonBlock(width: nameWidth, height: 14, radius: 7, reduceMotion: reduceMotion)
            Spacer(minLength: AidenSpacing.m)
            AidenBotSkeletonBlock(width: 51, height: 31, radius: 15.5, reduceMotion: reduceMotion)
        }
        .padding(.horizontal, AidenSettingsTokens.rowHPadding)
        .padding(.vertical, AidenSettingsTokens.rowVPadding)
        .frame(minHeight: AidenSettingsTokens.rowMinHeight)
    }
}
