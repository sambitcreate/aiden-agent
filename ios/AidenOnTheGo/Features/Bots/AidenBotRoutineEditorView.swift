import SwiftUI

/// Name, then frequency first, then the day and time, then what to do.
struct AidenBotRoutineEditorView: View {
    @Environment(\.dismiss) private var dismiss
    @Environment(\.aidenPalette) private var palette
    @State private var draft: AidenBotRoutineDraft
    @State private var model: AidenBotRoutineEditorModel
    @State private var isConfirmingDelete = false

    private static let weekdaySymbols = Calendar(identifier: .gregorian).veryShortWeekdaySymbols
    private static let weekdayNames = Calendar(identifier: .gregorian).weekdaySymbols

    private var routine: AidenBotRoutine? { model.routine }

    init(
        coordinator: AidenRemoteCoordinator,
        machine: String?,
        botID: String,
        routine: AidenBotRoutine?,
        prefill: AidenBotRoutineDraft? = nil,
        onChange: @escaping (AidenBotRoutineChange) -> Void
    ) {
        _draft = State(initialValue: routine.map(AidenBotRoutineDraft.init(routine:)) ?? prefill ?? AidenBotRoutineDraft())
        _model = State(initialValue: AidenBotRoutineEditorModel(
            coordinator: coordinator, machine: machine, botID: botID, routine: routine, onChange: onChange
        ))
    }

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    TextField("Name", text: $draft.name)
                }
                Section("How often") {
                    Picker("Frequency", selection: $draft.frequency) {
                        if draft.frequency == nil, let routine {
                            Text(routine.label).tag(AidenBotRoutineFrequency?.none)
                        }
                        ForEach(AidenBotRoutineFrequency.allCases) { Text($0.title).tag(Optional($0)) }
                    }
                    switch draft.frequency {
                    case .once:
                        DatePicker("Date", selection: $draft.onceDate, displayedComponents: .date)
                    case .weekly:
                        weekdayChips
                    case .monthly:
                        Picker("Day of the month", selection: $draft.dayOfMonth) {
                            ForEach(1...28, id: \.self) { Text("\($0)").tag($0) }
                        }
                    case .daily, .weekdays, nil:
                        EmptyView()
                    }
                    if draft.frequency != nil {
                        DatePicker("Time", selection: timeBinding, displayedComponents: .hourAndMinute)
                    }
                }
                Section("What should it do?") {
                    TextField("For example, give me a short brief for today.", text: $draft.message, axis: .vertical)
                        .lineLimit(3...8)
                }
                if routine != nil {
                    Section {
                        Button("Delete Routine", role: .destructive) { isConfirmingDelete = true }
                    }
                }
            }
            .scrollContentBackground(.hidden)
            .background(palette.canvas)
            .disabled(model.isBusy)
            .navigationTitle(routine == nil ? "New Routine" : "Routine")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                        .aidenBotBarButton()
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save") { Task { await model.save(draft) } }
                        .aidenBotBarButton()
                        .disabled(model.isBusy || !draft.isSaveable)
                }
            }
            .confirmationDialog("Delete this routine?", isPresented: $isConfirmingDelete, titleVisibility: .visible) {
                Button("Delete Routine", role: .destructive) { Task { await model.delete() } }
                Button("Cancel", role: .cancel) {}
            }
            .alert(
                "Couldn’t Save",
                isPresented: Binding(get: { model.message != nil }, set: { if !$0 { model.dismissMessage() } })
            ) {
                Button("OK", role: .cancel) {}
            } message: {
                Text(model.message ?? "")
            }
        }
        .onChange(of: model.isDone) { _, done in if done { dismiss() } }
    }

    private var weekdayChips: some View {
        HStack(spacing: 6) {
            ForEach(0..<7, id: \.self) { day in
                let selected = draft.weekdays.contains(day)
                Button {
                    if selected, draft.weekdays.count > 1 {
                        draft.weekdays.remove(day)
                    } else {
                        draft.weekdays.insert(day)
                    }
                } label: {
                    Text(Self.weekdaySymbols[day])
                        .font(.subheadline.weight(.semibold))
                        .frame(width: 36, height: 36)
                        .foregroundStyle(selected ? palette.onFillAccent : palette.foreground)
                        .background(selected ? palette.fillAccent : palette.raised, in: Circle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel(Self.weekdayNames[day])
                .accessibilityAddTraits(selected ? .isSelected : [])
            }
        }
    }

    private var timeBinding: Binding<Date> {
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
}
