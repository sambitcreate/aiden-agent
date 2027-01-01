import SwiftUI

/// One routine: its name, what it does, when, on which model, and how it has
/// gone. With changes to lose, Back becomes Cancel and asks first.
struct AidenBotRoutineEditorView: View {
    @Bindable var coordinator: AidenRemoteCoordinator
    let machine: String?
    let botID: String
    let botName: String

    @Environment(\.dismiss) private var dismiss
    @Environment(\.aidenPalette) private var palette
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?
    @State private var draft: AidenBotRoutineDraft
    /// What it opened with: nothing to lose until the draft differs.
    @State private var opened: AidenBotRoutineDraft
    @State private var model: AidenBotRoutineEditorModel
    /// The model this routine runs on, and its runs, where the Mac serves them.
    @State private var models: AidenBotRoutineModelsSession?
    @State private var isConfirmingDelete = false
    @State private var isConfirmingDiscard = false
    @State private var isDeleting = false
    @FocusState private var focused: Field?

    private enum Field { case name, message }


    private var routine: AidenBotRoutine? { model.routine }
    private var isDirty: Bool { draft != opened }
    private var canSave: Bool { !model.isBusy && draft.isSaveable && (routine == nil || isDirty) }

    init(
        coordinator: AidenRemoteCoordinator,
        machine: String?,
        botID: String,
        botName: String,
        routine: AidenBotRoutine?,
        prefill: AidenBotRoutineDraft? = nil,
        onChange: @escaping (AidenBotRoutineChange) -> Void
    ) {
        self.coordinator = coordinator
        self.machine = machine
        self.botID = botID
        self.botName = botName
        let opened = routine.map(AidenBotRoutineDraft.init(routine:)) ?? prefill ?? AidenBotRoutineDraft()
        _draft = State(initialValue: opened)
        _opened = State(initialValue: opened)
        _model = State(initialValue: AidenBotRoutineEditorModel(
            coordinator: coordinator, machine: machine, botID: botID, routine: routine, onChange: onChange
        ))
    }

    var body: some View {
        AidenLargeTitlePage(routine.map { "\($0.name)" } ?? "New routine") {
            words.disabled(model.isBusy)
            schedule.disabled(model.isBusy)
            if let routine {
                runs(routine)
                AidenDangerTextRow("Delete routine") { isConfirmingDelete = true }
                    .disabled(model.isBusy)
            }
        }
        .scrollDismissesKeyboard(.interactively)
        .navigationBarBackButtonHidden(isDirty || model.isBusy)
        .toolbar { bar }
        .task { await openModels() }
        .aidenConfirmCover(isPresented: isConfirmingDelete, onDismiss: { isConfirmingDelete = false }) {
            AidenConfirmCard(
                title: "Delete this routine?",
                message: "\(botName) stops doing it.",
                confirmTitle: "Delete routine",
                onCancel: { isConfirmingDelete = false },
                onConfirm: {
                    isConfirmingDelete = false
                    isDeleting = true
                    Task { await model.delete() }
                }
            )
        }
        .confirmationDialog("Discard changes?", isPresented: $isConfirmingDiscard, titleVisibility: .visible) {
            Button("Discard Changes", role: .destructive) { dismiss() }
            Button("Keep Editing", role: .cancel) {}
        }
        .alert(
            isDeleting ? "Couldn’t Delete" : "Couldn’t Save",
            isPresented: Binding(get: { model.message != nil }, set: { if !$0 { model.dismissMessage() } })
        ) {
            Button("OK", role: .cancel) { isDeleting = false }
        } message: {
            Text(model.message ?? "")
        }
        .aidenHaptic(.error, trigger: model.message)
        .onChange(of: model.ending) { _, ending in
            switch ending {
            case .saved: haptics?.play(.success)
            case .deleted: haptics?.play(.firm)
            case .outdated: haptics?.play(.error)
            case .unchanged: break
            case nil: return
            }
            dismiss()
        }
    }

    @ToolbarContentBuilder
    private var bar: some ToolbarContent {
        if isDirty, !model.isBusy {
            ToolbarItem(placement: .cancellationAction) {
                Button("Cancel") { isConfirmingDiscard = true }
                    .aidenBotBarButton()
            }
        }
        ToolbarItem(placement: .confirmationAction) {
            if model.isBusy {
                ProgressView().accessibilityLabel(isDeleting ? "Deleting" : "Saving")
            } else {
                Button("Save") {
                    focused = nil
                    Task { await model.save(draft) }
                }
                .aidenBotBarButton()
                .disabled(!canSave)
            }
        }
    }

    // MARK: What it does

    private var words: some View {
        VStack(alignment: .leading, spacing: AidenSpacing.xl) {
            AidenSettingsSection("Name") {
                AidenBotFieldRow("For example, Morning brief", text: $draft.name)
                    .focused($focused, equals: .name)
                    .submitLabel(.next)
                    .onSubmit { focused = .message }
                    .accessibilityLabel("Name")
            }
            AidenSettingsSection("What should it do?") {
                AidenBotFieldRow("For example, give me a short brief for today.", text: $draft.message, lines: 3...12)
                    .focused($focused, equals: .message)
                    .accessibilityLabel("What should it do?")
            }
        }
    }

    // MARK: When

    private var schedule: some View {
        AidenGroupedCard {
            AidenSettingsMenuRow(
                title: "How often",
                selection: choosing(\.frequency),
                options: (routine?.schedule == nil && routine != nil ? [nil] : []) + AidenBotRoutineFrequency.allCases,
                // A schedule this app can't read keeps the computer's words for it.
                label: { $0?.title ?? routine?.label ?? "" }
            )
            switch draft.frequency {
            case .once:
                picker("Date", selection: $draft.onceDate, .date)
                    .transition(.opacity)
            case .weekly:
                AidenBotRoutineWeekdays(selection: choosing(\.weekdays))
                    .transition(.opacity)
            case .monthly:
                AidenBotRoutineMonthDays(selection: choosing(\.dayOfMonth))
                    .transition(.opacity)
            case .daily, .weekdays, nil:
                EmptyView()
            }
            if draft.frequency != nil {
                picker("Time", selection: time, .hourAndMinute)
                    .transition(.opacity)
            }
            if let models { modelRow(models) }
        }
        .aidenAnimation(.settle, value: draft.frequency)
    }

    /// A choice made by tapping, which is felt.
    private func choosing<Value: Equatable>(_ keyPath: WritableKeyPath<AidenBotRoutineDraft, Value>) -> Binding<Value> {
        Binding {
            draft[keyPath: keyPath]
        } set: { value in
            guard draft[keyPath: keyPath] != value else { return }
            haptics?.play(.selection)
            draft[keyPath: keyPath] = value
        }
    }

    private func picker(_ title: LocalizedStringKey, selection: Binding<Date>, _ parts: DatePickerComponents) -> some View {
        DatePicker(selection: selection, displayedComponents: parts) {
            Text(title)
                .aidenType(.rowTitle)
                .foregroundStyle(palette.foreground)
        }
        .padding(.horizontal, AidenSettingsTokens.rowHPadding)
        .padding(.vertical, AidenSettingsTokens.rowVPadding)
        .frame(minHeight: AidenSettingsTokens.rowMinHeight)
        .aidenSeparatorInset(hasIcon: false)
    }

    private var time: Binding<Date> {
        Binding(
            get: {
                Calendar.current.date(bySettingHour: draft.hour, minute: draft.minute, second: 0, of: Date()) ?? Date()
            },
            set: { date in
                let parts = Calendar.current.dateComponents([.hour, .minute], from: date)
                draft.hour = parts.hour ?? 0
                draft.minute = parts.minute ?? 0
            }
        )
    }

    // MARK: Model and runs

    private func modelRow(_ models: AidenBotRoutineModelsSession) -> some View {
        NavigationLink {
            AidenRoutineModelForm(model: models.model, botName: botName, showsRuns: false)
        } label: {
            AidenSettingsRow(
                title: "Model",
                accessory: models.model.choice(botName: botName).map { .valueChevron("\($0)") } ?? .chevron
            )
        }
        .buttonStyle(AidenSettingsRowButtonStyle())
    }

    @ViewBuilder
    private func runs(_ routine: AidenBotRoutine) -> some View {
        let last = routine.lastRun(now: Date())?.asValue
        let runs = models?.model.runs ?? []
        if last != nil || !runs.isEmpty {
            VStack(alignment: .leading, spacing: AidenSpacing.s) {
                AidenGroupedCard {
                    if runs.isEmpty {
                        AidenSettingsRow(title: "Last run", accessory: last.map { .status("\($0.text)", tone: $0.tone) } ?? .none)
                    } else {
                        NavigationLink {
                            AidenRoutineRunsView(runs: runs)
                        } label: {
                            AidenSettingsRow(
                                title: "Runs so far",
                                accessory: last.map { .valueChevron("\(words($0))") } ?? .chevron
                            )
                        }
                        .buttonStyle(AidenSettingsRowButtonStyle())
                    }
                }
                if let problem = routine.lastError, routine.lastResult == .error || routine.lastResult == .blocked {
                    AidenBotPageNote(problem)
                }
            }
        }
    }

    private func words(_ status: AidenRowStatus) -> Text {
        Text(verbatim: status.text).foregroundStyle(Color(aidenHex: status.tone.textHex(palette)))
    }

    private func openModels() async {
        guard let routine, models == nil else { return }
        models = AidenBotRoutineModelsSession(
            coordinator: coordinator, machine: machine, botID: botID, routineID: routine.id
        )
        await models?.model.load()
    }
}

/// The days of a weekly routine. At least one stays on.
struct AidenBotRoutineWeekdays: View {
    @Binding var selection: Set<Int>

    /// Without a locale it only knows short names, which VoiceOver would read.
    private static let calendar: Calendar = {
        var calendar = Calendar(identifier: .gregorian)
        calendar.locale = .current
        return calendar
    }()
    /// Sunday is 0 on the wire; the row starts where the person's week does.
    private static var order: [Int] { (0..<7).map { ($0 + Calendar.current.firstWeekday - 1) % 7 } }

    var body: some View {
        HStack(spacing: 0) {
            ForEach(Self.order, id: \.self) { day in
                AidenBotRoutineDay(
                    title: Self.calendar.veryShortStandaloneWeekdaySymbols[day],
                    spoken: Self.calendar.standaloneWeekdaySymbols[day],
                    isSelected: selection.contains(day)
                ) {
                    if !selection.contains(day) {
                        selection.insert(day)
                    } else if selection.count > 1 {
                        selection.remove(day)
                    }
                }
            }
        }
        .padding(.horizontal, AidenSettingsTokens.rowHPadding - AidenSpacing.xs)
        .padding(.vertical, AidenSpacing.s)
        .aidenSeparatorInset(hasIcon: false)
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Days")
    }
}

/// The day of a monthly routine. It stops at 28, so every month has it.
struct AidenBotRoutineMonthDays: View {
    @Binding var selection: Int

    var body: some View {
        LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: 0), count: 7), spacing: AidenSpacing.xs) {
            ForEach(1...28, id: \.self) { day in
                AidenBotRoutineDay(title: "\(day)", spoken: "Day \(day)", isSelected: selection == day) { selection = day }
            }
        }
        .padding(.horizontal, AidenSettingsTokens.rowHPadding - AidenSpacing.xs)
        .padding(.vertical, AidenSpacing.s)
        .aidenSeparatorInset(hasIcon: false)
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Day of the month")
    }
}

private struct AidenBotRoutineDay: View {
    let title: String
    let spoken: String
    let isSelected: Bool
    let action: () -> Void

    @Environment(\.aidenPalette) private var palette

    var body: some View {
        let solid = palette.solidFill(.accent)
        Button(action: action) {
            Text(verbatim: title)
                .aidenType(.control)
                .monospacedDigit()
                .fontWeight(isSelected ? .semibold : .regular)
                // Seven across a phone leave no room to grow further.
                .dynamicTypeSize(...DynamicTypeSize.xxLarge)
                .foregroundStyle(isSelected ? Color(aidenHex: solid.contentHex) : palette.foreground)
                .frame(width: 36, height: 36)
                .background(isSelected ? Color(aidenHex: solid.fillHex) : .clear, in: Circle())
                .frame(maxWidth: .infinity, minHeight: AidenSettingsTokens.minimumHitSize)
                .contentShape(Rectangle())
                .aidenAnimation(.choose, value: isSelected)
        }
        .buttonStyle(AidenPressStyle())
        .accessibilityLabel(Text(verbatim: spoken))
        .accessibilityAddTraits(isSelected ? .isSelected : [])
        .accessibilityShowsLargeContentViewer { Text(verbatim: spoken) }
    }
}
