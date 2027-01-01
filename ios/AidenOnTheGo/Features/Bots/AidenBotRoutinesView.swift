import SwiftUI

/// The frequency choices, in the order the editor offers them.
enum AidenBotRoutineFrequency: String, CaseIterable, Identifiable {
    case once, daily, weekdays, weekly, monthly

    var id: String { rawValue }

    var title: String {
        switch self {
        case .once: "Once"
        case .daily: "Every day"
        case .weekdays: "Weekdays"
        case .weekly: "Weekly"
        case .monthly: "Monthly"
        }
    }
}

/// Local edits to one routine. Times stay 24-hour `HH:MM` strings so the
/// draft maps exactly onto the wire schedule.
struct AidenBotRoutineDraft: Equatable {
    var name = ""
    var message = ""
    var frequency: AidenBotRoutineFrequency = .daily
    var hour = 8
    var minute = 0
    var weekdays: Set<Int> = [1]
    var dayOfMonth = 1
    var onceDate = Date()
    var enabled = true

    init() {}

    init(routine: AidenBotRoutine) {
        name = routine.name
        message = routine.message
        enabled = routine.enabled
        guard let schedule = routine.schedule else { return }
        apply(schedule)
    }

    /// The editor prefilled from a Mac suggestion. Nothing exists on the Mac
    /// until the person saves it.
    init(suggestion: AidenBotRoutineSuggestion) {
        name = suggestion.name
        message = suggestion.prompt
        apply(suggestion.schedule)
    }

    private mutating func apply(_ schedule: AidenBotRoutineSchedule) {
        let parts = schedule.time.split(separator: ":").compactMap { Int($0) }
        if parts.count == 2 { hour = parts[0]; minute = parts[1] }
        switch schedule {
        case let .once(date, _):
            frequency = .once
            onceDate = Self.dateFormatter.date(from: date) ?? Date()
        case .daily: frequency = .daily
        case .weekdays: frequency = .weekdays
        case let .weekly(days, _):
            frequency = .weekly
            weekdays = Set(days)
        case let .monthly(day, _):
            frequency = .monthly
            dayOfMonth = day
        }
    }

    var time: String { String(format: "%02d:%02d", hour, minute) }

    func schedule() throws -> AidenBotRoutineSchedule {
        let schedule: AidenBotRoutineSchedule = switch frequency {
        case .once: .once(date: Self.dateFormatter.string(from: onceDate), time: time)
        case .daily: .daily(time: time)
        case .weekdays: .weekdays(time: time)
        case .weekly: .weekly(days: weekdays.sorted(), time: time)
        case .monthly: .monthly(day: dayOfMonth, time: time)
        }
        return try schedule.validated()
    }

    func createRequest(timezone: String = TimeZone.current.identifier) throws -> AidenBotRoutineCreateRequest {
        try AidenBotRoutineCreateRequest(
            name: name.trimmingCharacters(in: .whitespacesAndNewlines),
            schedule: schedule(),
            message: message.trimmingCharacters(in: .whitespacesAndNewlines),
            timezone: timezone
        )
    }

    /// The fields that changed, or nil when nothing did.
    func updateRequest(comparedTo routine: AidenBotRoutine) throws -> AidenBotRoutineUpdateRequest? {
        let nextName = name.trimmingCharacters(in: .whitespacesAndNewlines)
        let nextMessage = message.trimmingCharacters(in: .whitespacesAndNewlines)
        let nextSchedule = try schedule()
        let changedName = nextName == routine.name ? nil : nextName
        let changedMessage = nextMessage == routine.message ? nil : nextMessage
        let changedSchedule = nextSchedule == routine.schedule ? nil : nextSchedule
        guard changedName != nil || changedMessage != nil || changedSchedule != nil else { return nil }
        return try AidenBotRoutineUpdateRequest(
            name: changedName,
            schedule: changedSchedule,
            message: changedMessage,
            timezone: changedSchedule == nil ? nil : TimeZone.current.identifier
        )
    }

    var isSaveable: Bool { (try? createRequest()) != nil }

    static let dateFormatter: DateFormatter = {
        let formatter = DateFormatter()
        formatter.calendar = Calendar(identifier: .gregorian)
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.dateFormat = "yyyy-MM-dd"
        return formatter
    }()
}

enum AidenBotRoutinesCopy {
    static let tryDailyCheckIn = "Try a daily check-in"
}

/// A Bot's routines: the Profile reads them for its count, and the Routines
/// page shows and switches the same ones.
@MainActor
@Observable
final class AidenBotRoutinesModel {
    /// Where the first read stands: the skeleton shows only while it runs.
    enum Phase: Equatable { case loading, loaded, failed }

    let botID: String
    /// The Bot's own machine; nil follows the selected one.
    let machine: String?
    private(set) var routines: [AidenBotRoutine] = []
    private(set) var phase: Phase = .loading
    private(set) var errorMessage: String?
    private(set) var suggestion: AidenBotRoutineSuggestion?
    /// Switches flipped before the Mac answered, by routine id; the row shows
    /// this value, and it is dropped once the answer (or a failure) lands.
    private var pendingEnabled: [String: Bool] = [:]

    @ObservationIgnored private let coordinator: AidenRemoteCoordinator
    /// Bumped as each read goes out, so an older one can't replace a newer.
    @ObservationIgnored private var lastRead = 0

    init(coordinator: AidenRemoteCoordinator, machine: String?, botID: String) {
        self.coordinator = coordinator
        self.machine = machine
        self.botID = botID
    }

    /// How many there are, once known.
    var count: Int? { phase == .loaded ? routines.count : nil }

    func isOn(_ routine: AidenBotRoutine) -> Bool { pendingEnabled[routine.id] ?? routine.enabled }
    func isSwitching(_ routine: AidenBotRoutine) -> Bool { pendingEnabled[routine.id] != nil }

    func apply(_ change: AidenBotRoutineChange) {
        switch change {
        case let .saved(routine):
            routines.removeAll { $0.id == routine.id }
            routines.append(routine)
            persist()
        case let .deleted(id):
            routines.removeAll { $0.id == id }
            persist()
        case let .stale(message):
            Task {
                await load()
                errorMessage = message
            }
        }
    }

    private func persist() {
        guard let context = try? coordinator.botContext(on: machine) else { return }
        coordinator.readSnapshotCache.enqueueSave(
            routines,
            key: AidenReadSnapshotKey.botRoutines(botId: botID),
            instanceId: context.instanceId,
            deviceId: context.deviceId
        )
    }

    func load() async {
        lastRead += 1
        let read = lastRead
        // Saved routines stay on screen while a read runs; only a cold one shimmers.
        if phase == .failed, routines.isEmpty { phase = .loading }
        if let context = try? coordinator.botContext(on: machine), routines.isEmpty,
           let cached = await coordinator.readSnapshotCache.load(
               [AidenBotRoutine].self,
               key: AidenReadSnapshotKey.botRoutines(botId: botID),
               instanceId: context.instanceId,
               deviceId: context.deviceId
           ),
           coordinator.holds(context), !Task.isCancelled, routines.isEmpty {
            routines = cached.payload
            phase = .loaded
        }
        guard let context = try? coordinator.botContext(on: machine),
              let client = try? coordinator.remoteClient(for: context) else {
            if phase != .loaded { phase = .failed }
            errorMessage = "Connect to your computer to see routines."
            return
        }
        do {
            let loaded = try await client.botRoutines(botId: botID)
            guard coordinator.holds(context), !Task.isCancelled, read == lastRead else { return }
            routines = loaded
            phase = .loaded
            errorMessage = nil
            persist()
            suggestion = await aidenBotRoutineSuggestion(
                routines: loaded,
                hostFeatures: coordinator.botServer(on: machine)?.features,
                load: { try await client.botRoutineSuggestions(botId: botID) }
            )
        } catch {
            if aidenIsCancellation(error) { return }
            if await coordinator.handleCredentialRevocation(error, context: context) { return }
            guard coordinator.holds(context), !Task.isCancelled, read == lastRead else { return }
            // Routines already shown stay usable; with none, Try again reads them once more.
            if phase != .loaded { phase = .failed }
            errorMessage = "Routines couldn’t be loaded."
        }
    }

    /// The switch flips now and stays put while the Mac answers; a failure puts
    /// it back and says so. The task is false only when the Mac refused it.
    func setEnabled(_ routine: AidenBotRoutine, _ enabled: Bool) -> Task<Bool, Never>? {
        guard pendingEnabled[routine.id] == nil else { return nil }
        pendingEnabled[routine.id] = enabled
        return Task { await send(routine, enabled) }
    }

    private func send(_ routine: AidenBotRoutine, _ enabled: Bool) async -> Bool {
        defer { pendingEnabled[routine.id] = nil }
        guard let context = try? coordinator.botContext(on: machine),
              let client = try? coordinator.remoteClient(for: context),
              let request = try? AidenBotRoutineUpdateRequest(enabled: enabled) else { return true }
        do {
            let updated = try await client.updateBotRoutine(
                botId: botID,
                routineId: routine.id,
                revision: routine.revision,
                request: request
            )
            guard coordinator.holds(context), let index = routines.firstIndex(where: { $0.id == updated.id }) else { return true }
            routines[index] = updated
            persist()
            return true
        } catch is CancellationError {
            return true
        } catch {
            let failure = AidenBotRoutineFailure(error)
            await load()
            errorMessage = failure.needsReload ? failure.message : "That change wasn’t saved. Please try again."
            return false
        }
    }
}

/// Profile → Routines: each routine's name, the host's schedule label, and an
/// enabled switch that flips at once, plus "Add routine". A Bot with no routines on a Mac that
/// serves `bot-proactive-v1` also offers "Try a daily check-in".
struct AidenBotRoutinesPage: View {
    @Bindable var coordinator: AidenRemoteCoordinator
    let model: AidenBotRoutinesModel
    /// False on a Mac that serves only the routines' models.
    let showsRoutines: Bool
    let canWrite: Bool

    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?
    @State private var editing: AidenBotRoutineEditorTarget?
    @State private var modelRoutine: AidenBotRoutine?

    private var offersModels: Bool { coordinator.botServer(on: model.machine)?.supportsBotRoutineModels == true }

    var body: some View {
        AidenLargeTitlePage("Routines") {
            if showsRoutines { routines }
            if offersModels {
                AidenSettingsSection {
                    NavigationLink {
                        AidenBotRoutineModelDirectoryView(coordinator: coordinator, machine: model.machine, botID: model.botID)
                    } label: {
                        AidenSettingsRow(title: "Routine models", accessory: .chevron)
                    }
                    .buttonStyle(AidenSettingsRowButtonStyle())
                }
            }
        }
        .refreshable { await model.load() }
        .sheet(item: $modelRoutine) { routine in
            AidenBotRoutineModelsView(
                coordinator: coordinator, machine: model.machine, botID: model.botID, routineID: routine.id
            )
        }
        .sheet(item: $editing) { target in
            AidenBotRoutineEditorView(
                coordinator: coordinator,
                machine: model.machine,
                botID: model.botID,
                routine: target.routine,
                prefill: target.prefill,
                onChange: model.apply
            )
        }
    }

    private var routines: some View {
        AidenSettingsSection(footer: model.errorMessage.map { "\($0)" }) {
            if model.phase == .loading, model.routines.isEmpty {
                AidenSkeletonRow(showsIcon: false, showsSubtitle: true)
            }
            ForEach(model.routines) { routine in
                row(routine)
            }
            if model.routines.isEmpty, let suggestion = model.suggestion {
                AidenSettingsRow(
                    title: "\(AidenBotRoutinesCopy.tryDailyCheckIn)",
                    subtitle: "\(suggestion.label)",
                    accessory: .chevron,
                    disabledReason: nil,
                    action: canWrite ? { editing = .suggestion(suggestion) } : nil
                )
            }
            switch model.phase {
            case .loaded:
                AidenSettingsRow(
                    title: "Add routine",
                    action: canWrite ? { editing = .new } : nil
                )
            case .failed where model.routines.isEmpty:
                AidenSettingsRow(
                    title: "Try again",
                    action: { Task { await model.load() } }
                )
            case .loading, .failed:
                EmptyView()
            }
        }
    }

    /// The row opens the routine; its switch turns it on or off in place.
    private func row(_ routine: AidenBotRoutine) -> some View {
        let isOn = Binding(
            get: { model.isOn(routine) },
            set: { enabled in
                guard let sending = model.setEnabled(routine, enabled) else { return }
                Task { if await !sending.value { haptics?.play(.error) } }
            }
        )
        return HStack(spacing: 0) {
            AidenSettingsRow(
                title: "\(routine.name)",
                subtitle: "\(routine.label)",
                action: canWrite ? { editing = .existing(routine) } : nil
            )
            Toggle(routine.name, isOn: isOn)
                .aidenSwitchStyle()
                .labelsHidden()
                .disabled(!canWrite || model.isSwitching(routine))
                .padding(.trailing, AidenSettingsTokens.rowHPadding)
        }
        .contextMenu {
            if canWrite {
                Button("Edit", systemImage: "pencil") { editing = .existing(routine) }
            }
            if offersModels {
                Button("Model", systemImage: "slider.horizontal.3") { modelRoutine = routine }
            }
        }
        .accessibilityActions {
            if offersModels {
                Button("Model for \(routine.name)") { modelRoutine = routine }
            }
        }
        // The row and its switch together are the card's row.
        .aidenSeparatorInset(hasIcon: false)
    }
}

/// The suggestion to offer: only for a Bot with no routines, only when the
/// Mac serves `bot-proactive-v1`, and nothing when the lookup fails.
func aidenBotRoutineSuggestion(
    routines: [AidenBotRoutine],
    hostFeatures: [String]?,
    load: () async throws -> [AidenBotRoutineSuggestion]
) async -> AidenBotRoutineSuggestion? {
    guard routines.isEmpty,
          AidenBotHostFeature.isAdvertised(AidenBotHostFeature.proactive, by: hostFeatures) else { return nil }
    return (try? await load())?.first
}

enum AidenBotRoutineEditorTarget: Identifiable {
    case new
    case existing(AidenBotRoutine)
    /// A new routine prefilled from the Mac's suggestion.
    case suggestion(AidenBotRoutineSuggestion)

    var id: String {
        switch self {
        case .new: "new"
        case let .existing(routine): routine.id
        case let .suggestion(suggestion): "suggestion-\(suggestion.id)"
        }
    }

    var routine: AidenBotRoutine? {
        if case let .existing(routine) = self { return routine }
        return nil
    }

    var prefill: AidenBotRoutineDraft? {
        if case let .suggestion(suggestion) = self { return AidenBotRoutineDraft(suggestion: suggestion) }
        return nil
    }
}

enum AidenBotRoutineChange {
    case saved(AidenBotRoutine)
    case deleted(String)
    /// The routine changed or vanished on the Mac; the list must reload.
    case stale(String)
}

/// How a routine save or delete failed. A stale `If-Match` (409
/// `revision_conflict`) or a routine removed on the Mac (404) cannot be fixed
/// by retrying with the same revision, so the list reloads instead.
enum AidenBotRoutineFailure: Equatable {
    case changedOnMac
    case removedOnMac
    case other(String)

    init(_ error: Error) {
        if case let AidenRemoteClientError.server(status, body) = error {
            if status == 409 || body.code == AidenRemoteErrorCode(rawValue: "revision_conflict") {
                self = .changedOnMac
                return
            }
            if status == 404 {
                self = .removedOnMac
                return
            }
        }
        self = .other(error.localizedDescription)
    }

    var message: String {
        switch self {
        case .changedOnMac: "This routine changed on your computer. Review it and try again."
        case .removedOnMac: "This routine was removed on your computer."
        case let .other(message): message
        }
    }

    var needsReload: Bool {
        if case .other = self { return false }
        return true
    }
}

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
