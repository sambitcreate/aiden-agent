import SwiftUI

/// Name, then frequency first, then the day and time, then what to do.
struct AidenBotRoutineEditorView: View {
    @Bindable var coordinator: AidenRemoteCoordinator
    let machine: String?
    let botID: String
    let routine: AidenBotRoutine?
    var prefill: AidenBotRoutineDraft?
    let onChange: (AidenBotRoutineChange) -> Void

    @Environment(\.dismiss) private var dismiss
    @Environment(\.aidenPalette) private var palette
    @State private var draft = AidenBotRoutineDraft()
    @State private var isSaving = false
    @State private var errorMessage: String?
    @State private var createKey = UUID()
    @State private var isConfirmingDelete = false

    private static let weekdaySymbols = Calendar(identifier: .gregorian).veryShortWeekdaySymbols
    private static let weekdayNames = Calendar(identifier: .gregorian).weekdaySymbols

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    TextField("Name", text: $draft.name)
                }
                Section("How often") {
                    Picker("Frequency", selection: $draft.frequency) {
                        ForEach(AidenBotRoutineFrequency.allCases) { Text($0.title).tag($0) }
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
                    case .daily, .weekdays:
                        EmptyView()
                    }
                    DatePicker("Time", selection: timeBinding, displayedComponents: .hourAndMinute)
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
            .disabled(isSaving)
            .navigationTitle(routine == nil ? "New Routine" : "Routine")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                        .aidenBotBarButton()
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save") { Task { await save() } }
                        .aidenBotBarButton()
                        .disabled(isSaving || !draft.isSaveable)
                }
            }
            .confirmationDialog("Delete this routine?", isPresented: $isConfirmingDelete, titleVisibility: .visible) {
                Button("Delete Routine", role: .destructive) { Task { await delete() } }
                Button("Cancel", role: .cancel) {}
            }
            .alert(
                "Couldn’t Save",
                isPresented: Binding(get: { errorMessage != nil }, set: { if !$0 { errorMessage = nil } })
            ) {
                Button("OK", role: .cancel) { errorMessage = nil }
            } message: {
                Text(errorMessage ?? "")
            }
        }
        .onAppear {
            if let routine {
                draft = AidenBotRoutineDraft(routine: routine)
            } else if let prefill {
                draft = prefill
            }
        }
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

    @MainActor
    private func save() async {
        guard let context = try? coordinator.botContext(on: machine),
              let client = try? coordinator.remoteClient(for: context) else { return }
        isSaving = true
        defer { isSaving = false }
        do {
            if let routine {
                guard let request = try draft.updateRequest(comparedTo: routine) else {
                    dismiss()
                    return
                }
                let updated = try await client.updateBotRoutine(
                    botId: botID,
                    routineId: routine.id,
                    revision: routine.revision,
                    request: request
                )
                onChange(.saved(updated))
            } else {
                let created = try await client.createBotRoutine(
                    botId: botID,
                    request: try draft.createRequest(),
                    idempotencyKey: createKey
                )
                onChange(.saved(created))
            }
            dismiss()
        } catch is CancellationError {
            return
        } catch {
            if !aidenBotSessionFailureIsAmbiguous(error) { createKey = UUID() }
            let failure = AidenBotRoutineFailure(error)
            if routine != nil, failure.needsReload {
                // Retrying with this revision can only fail again.
                onChange(.stale(failure.message))
                dismiss()
            } else {
                errorMessage = failure.message
            }
        }
    }

    @MainActor
    private func delete() async {
        guard let routine, let context = try? coordinator.botContext(on: machine),
              let client = try? coordinator.remoteClient(for: context) else { return }
        isSaving = true
        defer { isSaving = false }
        do {
            try await client.deleteBotRoutine(botId: botID, routineId: routine.id, revision: routine.revision)
            onChange(.deleted(routine.id))
            dismiss()
        } catch is CancellationError {
            return
        } catch {
            let failure = AidenBotRoutineFailure(error)
            if failure.needsReload {
                onChange(.stale(failure.message))
                dismiss()
            } else {
                errorMessage = failure.message
            }
        }
    }
}
