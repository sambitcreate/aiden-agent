import SwiftUI

/// What the Scheduled page shows under its title, worked out from the model
/// so the page only lays it out.
enum AidenScheduledListContent: Equatable {
    /// The paired phone may not read this computer's schedules.
    case noAccess
    /// Nothing read yet: placeholder rows.
    case loading
    /// The tasks couldn't be read and none are saved here, so the page can't
    /// say whether there are any.
    case unread(String)
    /// Read, and the computer has no tasks.
    case empty
    /// The tasks, by name.
    case tasks

    static func resolve(canRead: Bool, isOffline: Bool, hasRead: Bool, failure: String?, taskCount: Int) -> Self {
        guard canRead else { return .noAccess }
        if taskCount > 0 { return .tasks }
        if hasRead { return .empty }
        if isOffline { return .unread(String(localized: "The computer is offline.")) }
        return failure.map { .unread($0) } ?? .loading
    }
}

/// Scheduled: each task with when it runs and its switch. A new one starts in
/// a chat with Aiden, which proposes it for review, or from + with controls.
struct AidenScheduledTasksView: View {
    @State private var model: AidenScheduledTasksModel
    /// The computer whose schedules show.
    @State private var picker: AidenNewWorkPicker
    private let coordinator: AidenRemoteCoordinator
    /// Opens a no-workspace chat prefilled with a scheduled-task prompt.
    /// Returns an error message if starting the chat failed, or nil on success.
    private let onAskAiden: (@MainActor (AidenNewWorkTarget, String) async -> String?)?
    @State private var openTaskID: String?
    @State private var isCreating = false
    @State private var chatStart = AidenScheduledChatStart()
    /// Which prompt's chat is being opened, for its row's spinner.
    @State private var startingPrompt: String?
    @State private var isShowingSettings = false

    init(
        coordinator: AidenRemoteCoordinator,
        onAskAiden: (@MainActor (AidenNewWorkTarget, String) async -> String?)? = nil
    ) {
        self.coordinator = coordinator
        self.onAskAiden = onAskAiden
        let picker = AidenNewWorkPicker(coordinator: coordinator, kind: .reading)
        _picker = State(initialValue: picker)
        _model = State(initialValue: AidenScheduledTasksModel(coordinator: coordinator, machine: picker.target))
    }

    private var content: AidenScheduledListContent {
        .resolve(
            canRead: model.canReadSchedules, isOffline: model.isOffline,
            hasRead: model.hasRead, failure: model.loadFailure, taskCount: model.tasks.count
        )
    }

    private var canChange: Bool { model.canManageSchedules && model.isConnected }
    private var showsAskAiden: Bool {
        (content == .tasks || content == .empty) && onAskAiden != nil && picker.target != nil
    }

    var body: some View {
        AidenLargeTitlePage("Scheduled", titleDisplayMode: .large) {
            if picker.showsPicker {
                AidenNewWorkMachinePicker(picker: picker)
                    .disabled(chatStart.isStarting)
                    .padding(.horizontal, AidenSettingsTokens.captionHPadding)
            }
            switch content {
            case .noAccess:
                AidenPlainNotice(
                    "Schedule access required",
                    message: String(localized: "Turn on schedule access for this phone in Aiden Agent on your computer to see its tasks.")
                )
            case .loading:
                AidenRuledRows {
                    ForEach(0..<4, id: \.self) { index in
                        AidenSkeletonRow(showsIcon: false, titleWidth: [0.4, 0.48, 0.34, 0.44][index])
                            .padding(.horizontal, AidenSettingsTokens.captionHPadding - AidenSettingsTokens.rowHPadding)
                    }
                }
                .accessibilityElement(children: .ignore)
                .accessibilityLabel("Loading tasks")
            case .unread(let reason):
                AidenLoadFailureLine("Couldn't load your scheduled tasks.", reason: reason) { await model.load() }
            case .empty:
                AidenPlainNotice(
                    "No scheduled tasks",
                    message: showsAskAiden
                        ? String(localized: "Ask Aiden in a chat, or start from a suggestion below.")
                        : String(localized: "Create a task to run Aiden on a schedule.")
                )
            case .tasks:
                VStack(alignment: .leading, spacing: AidenSpacing.s) {
                    AidenRuledRows {
                        ForEach(model.tasksByName) { task in
                            AidenScheduledTaskRow(
                                name: task.name,
                                detail: AidenScheduledTaskPresentation.cadence(schedule: task.schedule),
                                status: .resolve(task, enabled: model.pendingEnabled[task.id]),
                                canToggle: canChange && !model.isMutating,
                                onOpen: { openTaskID = task.id },
                                onToggle: { value in Task { await model.setEnabled(task, value) } }
                            )
                        }
                    }
                    if let note {
                        AidenCardListNote("\(note)")
                            .padding(.horizontal, AidenSettingsTokens.captionHPadding)
                    }
                }
            }
            if content == .empty, showsAskAiden { suggestions }
            if showsAskAiden || (content == .tasks && model.canManageSchedules) { actions }
        }
        .aidenAnimation(.change, value: content)
        .aidenAnimation(.change, value: model.tasksByName.map(\.id))
        .aidenAnimation(.change, value: note)
        .toolbar {
            ToolbarItem(placement: .primaryAction) {
                Button("New scheduled task", systemImage: "plus") { isCreating = true }
                    .disabled(!canChange || model.isMutating || chatStart.isStarting)
                    .accessibilityHint("Set up with controls")
                    .accessibilityIdentifier("scheduled.create.manual")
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
            get: { model.presentedError != nil && !isCreating && !isShowingSettings && openTaskID == nil },
            set: { if !$0 { model.presentedError = nil } }
        )) { Button("OK") { model.presentedError = nil } } message: {
            Text(model.presentedError ?? "")
        }
        .task(id: picker.target) {
            if picker.target != model.machine {
                chatStart.cancel()
                model.setHapticsActive(false)
                model = AidenScheduledTasksModel(coordinator: coordinator, machine: picker.target)
                model.setHapticsActive(true)
            }
            await model.load()
        }
        .onChange(of: model.isConnected) { _, isConnected in
            // The page can be open before its computer is back.
            if isConnected { Task { await model.load() } }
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
        .onDisappear {
            chatStart.cancel()
            model.setHapticsActive(false)
        }
    }

    private var suggestions: some View {
        VStack(alignment: .leading, spacing: AidenSpacing.xs) {
            AidenSectionCaption("Suggestions")
            AidenRuledRows {
                ForEach(AidenScheduledTaskSuggestion.all) { suggestion in
                    askRow(
                        suggestion.title,
                        detail: "\(suggestion.cadenceLabel)\n\(suggestion.subtitle)",
                        prompt: suggestion.prefillPrompt
                    )
                    .accessibilityHint("Starts a prefilled chat with Aiden.")
                    .accessibilityIdentifier("scheduled.suggestion.\(suggestion.id)")
                }
            }
        }
    }

    private var actions: some View {
        AidenRuledRows {
            if showsAskAiden {
                askRow(
                    String(localized: "Ask Aiden to set one up"),
                    detail: String(localized: "Create, change, pause, or remove scheduled work in a chat. Aiden proposes the timing and access for you to review before anything is saved."),
                    prompt: AidenScheduledTaskSuggestion.defaultAskAidenPrompt
                )
                .accessibilityIdentifier("scheduled.banner.askAiden")
            }
            if content == .tasks, model.canManageSchedules {
                AidenPageLinkRow(title: String(localized: "Task settings")) { isShowingSettings = true }
                    .disabled(!model.isConnected || model.isMutating)
                    .accessibilityIdentifier("scheduled.settings")
            }
        }
    }

    private func askRow(_ title: String, detail: String, prompt: String) -> some View {
        AidenPageLinkRow(title: title, detail: detail, isBusy: chatStart.isStarting && startingPrompt == prompt) {
            guard let onAskAiden, let target = picker.target else { return }
            startingPrompt = prompt
            chatStart.start({ await onAskAiden(target, prompt) }, say: { model.presentedError = $0 })
        }
        .disabled(chatStart.isStarting)
    }

    /// Why the switches can't be flipped or don't count, when that's so;
    /// otherwise the last outcome, if any.
    private var note: String? {
        guard model.isConnected else {
            return model.isOffline ? String(localized: "Offline. The switches work again once the computer is back.") : nil
        }
        if !model.canWriteSchedules { return String(localized: "View only. This phone can see the tasks but not change them.") }
        if model.settings?.enabled == false { return String(localized: "Scheduled tasks are off on this computer, so none of these run. Turn them on in Task settings.") }
        return model.outcomeMessage
    }
}
