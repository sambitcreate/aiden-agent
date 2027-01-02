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

/// Scheduled: Ask Aiden in a no-workspace chat (primary path) or set up with
/// controls manually, matching Desktop's two-path workflow. Each task shows its
/// name and its switch, or "Running" or "Failed".
struct AidenScheduledTasksView: View {
    @Environment(\.aidenPalette) private var palette
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @ScaledMetric(relativeTo: .body) private var suggestionIconWidth: CGFloat = AidenSettingsTokens.iconColumnWidth
    @State private var model: AidenScheduledTasksModel
    /// The computer whose schedules show.
    @State private var picker: AidenNewWorkPicker
    private let coordinator: AidenRemoteCoordinator
    /// Opens a no-workspace chat prefilled with a scheduled-task prompt.
    /// Returns an error message if starting the chat failed, or nil on success.
    private let onAskAiden: (@MainActor (AidenNewWorkTarget, String) async -> String?)?
    @State private var openTaskID: String?
    @State private var isCreating = false
    @State private var isStartingAssistantChat = false
    @State private var assistantChatTask: Task<Void, Never>?
    @State private var isShowingSettings = false

    /// How many placeholder rows a cold load shows.
    private static let placeholderRows = 4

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
        .resolve(canRead: model.canReadSchedules, isLoading: model.isLoading, taskCount: model.tasks.count)
    }

    private var canChange: Bool { model.canManageSchedules && model.isConnected }
    private var showsAskAidenContent: Bool {
        (content == .tasks || content == .empty) && onAskAiden != nil && picker.target != nil
    }
    private var canAskAiden: Bool { showsAskAidenContent && !isStartingAssistantChat }

    var body: some View {
        AidenLargeTitlePage("Scheduled") {
            if picker.showsPicker {
                AidenGroupedCard {
                    AidenNewWorkMachinePicker(picker: picker)
                        .disabled(isStartingAssistantChat)
                        .padding(.horizontal, AidenSettingsTokens.rowHPadding)
                        .padding(.vertical, AidenSettingsTokens.rowVPadding)
                }
            }
            if showsAskAidenContent {
                askAidenBanner
            }
            switch content {
            case .noAccess:
                ContentUnavailableView(
                    "Schedule access required",
                    systemImage: "lock.shield",
                    description: Text(
                        "Turn on schedule access for this phone in Aiden Agent on your computer to see its tasks.")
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
                    description: Text(
                        showsAskAidenContent
                            ? "Ask Aiden in a chat, or start from a suggestion below."
                            : "Create a task to run Aiden on a schedule."
                    )
                )
                if showsAskAidenContent {
                    suggestionsSection
                }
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
                        AidenSettingsRow(
                            title: "Schedule settings", accessory: .chevron, action: { isShowingSettings = true }
                        )
                        .disabled(!model.isConnected || model.isMutating)
                    }
                }
            }
        }
        .toolbar {
            ToolbarItem(placement: .primaryAction) {
                if onAskAiden != nil {
                    Menu {
                        Button {
                            startAskAiden(prefill: AidenScheduledTaskSuggestion.defaultAskAidenPrompt)
                        } label: {
                            Label("Ask Aiden in chat", systemImage: "sparkles")
                        }
                        .disabled(!canAskAiden)
                        .accessibilityIdentifier("scheduled.create.askAiden")

                        Button {
                            isCreating = true
                        } label: {
                            Label("Set up with controls", systemImage: "slider.horizontal.3")
                        }
                        .disabled(!canChange || model.isMutating || isStartingAssistantChat)
                        .accessibilityIdentifier("scheduled.create.manual")
                    } label: {
                        Label("New scheduled task", systemImage: "plus")
                    }
                    .disabled((!canAskAiden && (!canChange || model.isMutating)) || isStartingAssistantChat)
                    .accessibilityIdentifier("scheduled.create.menu")
                } else {
                    Button {
                        isCreating = true
                    } label: {
                        Label("New scheduled task", systemImage: "plus")
                    }
                    .disabled(!canChange || model.isMutating)
                }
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
        .alert(
            "Scheduled tasks",
            isPresented: Binding(
                get: { model.presentedError != nil && !isCreating && !isShowingSettings && openTaskID == nil },
                set: { if !$0 { model.presentedError = nil } }
            )
        ) {
            Button("OK") { model.presentedError = nil }
        } message: {
            Text(model.presentedError ?? "")
        }
        .task(id: picker.target) {
            if picker.target != model.machine {
                assistantChatTask?.cancel()
                assistantChatTask = nil
                isStartingAssistantChat = false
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
        .onDisappear {
            assistantChatTask?.cancel()
            assistantChatTask = nil
            isStartingAssistantChat = false
            model.setHapticsActive(false)
        }
    }

    /// Mirrors Desktop's top "Describe it in your own words" card so both
    /// Ask Aiden (primary) and Manual setup are clear right on the page.
    private var askAidenBanner: some View {
        AidenGroupedCard {
            VStack(alignment: .leading, spacing: AidenSpacing.m) {
                VStack(alignment: .leading, spacing: AidenSpacing.xs) {
                    Text("Describe it in your own words")
                        .font(.headline)
                        .foregroundStyle(palette.foreground)
                    Text(
                        "Ask Aiden in a chat to create, change, pause, or remove scheduled work. Aiden proposes the timing and access for you to review before anything is saved."
                    )
                    .font(.footnote)
                    .foregroundStyle(palette.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                }

                ViewThatFits(in: .horizontal) {
                    HStack(spacing: AidenSpacing.s) {
                        askAidenBannerButtons
                    }
                    VStack(alignment: .leading, spacing: AidenSpacing.s) {
                        askAidenBannerButtons
                    }
                }
            }
            .padding(.horizontal, AidenSettingsTokens.rowHPadding)
            .padding(.vertical, AidenSpacing.l)
        }
    }

    @ViewBuilder
    private var askAidenBannerButtons: some View {
        Button {
            startAskAiden(prefill: AidenScheduledTaskSuggestion.defaultAskAidenPrompt)
        } label: {
            HStack(spacing: AidenSpacing.xs) {
                if isStartingAssistantChat {
                    ProgressView()
                        .controlSize(.small)
                        .tint(palette.onFillAccent)
                } else {
                    Image(systemName: "sparkles")
                        .font(.footnote.weight(.semibold))
                }
                Text("Ask Aiden")
                    .font(.subheadline.weight(.semibold))
                    .lineLimit(1)
            }
            .padding(.horizontal, AidenSpacing.l)
            .padding(.vertical, AidenSpacing.s)
            .frame(minHeight: AidenSettingsTokens.minimumHitSize)
        }
        .buttonStyle(AidenSolidFillButtonStyle(shape: Capsule()))
        .disabled(!canAskAiden)
        .accessibilityIdentifier("scheduled.banner.askAiden")

        if canChange {
            Button {
                isCreating = true
            } label: {
                Text("Set up manually")
                    .font(.subheadline.weight(.medium))
                    .lineLimit(1)
                    .padding(.horizontal, AidenSpacing.l)
                    .padding(.vertical, AidenSpacing.s)
                    .frame(minHeight: AidenSettingsTokens.minimumHitSize)
            }
            .buttonStyle(AidenScheduledSecondaryPillButtonStyle(colorScheme: colorScheme))
            .disabled(model.isMutating || isStartingAssistantChat)
            .accessibilityIdentifier("scheduled.banner.manual")
        }
    }

    private var suggestionsSection: some View {
        AidenSettingsSection("Suggestions") {
            ForEach(AidenScheduledTaskSuggestion.all) { suggestion in
                Button {
                    startAskAiden(prefill: suggestion.prefillPrompt)
                } label: {
                    HStack(alignment: .top, spacing: AidenSpacing.m) {
                        Image(systemName: suggestion.systemImage)
                            .font(.body.weight(.medium))
                            .foregroundStyle(palette.accent)
                            .frame(width: suggestionIconWidth, alignment: .center)
                            .padding(.top, 2)
                            .accessibilityHidden(true)
                        VStack(alignment: .leading, spacing: AidenSpacing.xs) {
                            if dynamicTypeSize.isAccessibilitySize {
                                VStack(alignment: .leading, spacing: AidenSpacing.xs) {
                                    Text(suggestion.title)
                                        .font(.body.weight(.medium))
                                        .foregroundStyle(palette.foreground)
                                    Text(suggestion.cadenceLabel)
                                        .font(.caption.weight(.medium))
                                        .foregroundStyle(palette.secondary)
                                }
                            } else {
                                HStack(alignment: .firstTextBaseline, spacing: AidenSpacing.s) {
                                    Text(suggestion.title)
                                        .font(.body.weight(.medium))
                                        .foregroundStyle(palette.foreground)
                                    Spacer(minLength: AidenSpacing.xs)
                                    Text(suggestion.cadenceLabel)
                                        .font(.caption.weight(.medium))
                                        .foregroundStyle(palette.secondary)
                                }
                            }
                            Text(suggestion.subtitle)
                                .font(.footnote)
                                .foregroundStyle(palette.secondary)
                                .fixedSize(horizontal: false, vertical: true)
                        }
                        .multilineTextAlignment(.leading)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    }
                    .padding(.horizontal, AidenSettingsTokens.rowHPadding)
                    .padding(.vertical, AidenSpacing.m)
                    .contentShape(Rectangle())
                }
                .buttonStyle(AidenSettingsRowButtonStyle())
                .aidenSeparatorInset(AidenSettingsTokens.rowHPadding + suggestionIconWidth + AidenSpacing.m)
                .disabled(!canAskAiden)
                .accessibilityHint("Starts a prefilled chat with Aiden.")
                .accessibilityIdentifier("scheduled.suggestion.\(suggestion.id)")
            }
        }
    }

    private func startAskAiden(prefill: String) {
        guard let onAskAiden, let target = picker.target, !isStartingAssistantChat else { return }
        assistantChatTask?.cancel()
        isStartingAssistantChat = true
        assistantChatTask = Task {
            defer {
                isStartingAssistantChat = false
                assistantChatTask = nil
            }
            let error = await onAskAiden(target, prefill)
            guard !Task.isCancelled, picker.target == target else { return }
            if let error {
                model.presentedError = error
            }
        }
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

private struct AidenScheduledSecondaryPillButtonStyle: ButtonStyle {
    @Environment(\.aidenPalette) private var palette
    @Environment(\.isEnabled) private var isEnabled
    let colorScheme: ColorScheme

    func makeBody(configuration: Configuration) -> some View {
        let baseOpacity = colorScheme == .dark ? 0.18 : 0.12
        let pressedOpacity = colorScheme == .dark ? 0.26 : 0.18
        configuration.label
            .foregroundStyle(isEnabled ? palette.foreground : palette.secondary)
            .background(
                Capsule().fill(
                    palette.foreground.opacity(
                        isEnabled ? (configuration.isPressed ? pressedOpacity : baseOpacity) : baseOpacity * 0.6
                    )
                )
            )
            .contentShape(Capsule())
    }
}
