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
        if parts.count == 2 {
            hour = parts[0]
            minute = parts[1]
        }
        switch schedule {
        case .once(let date, _):
            frequency = .once
            onceDate = Self.dateFormatter.date(from: date) ?? Date()
        case .daily: frequency = .daily
        case .weekdays: frequency = .weekdays
        case .weekly(let days, _):
            frequency = .weekly
            weekdays = Set(days)
        case .monthly(let day, _):
            frequency = .monthly
            dayOfMonth = day
        }
    }

    var time: String { String(format: "%02d:%02d", hour, minute) }

    func schedule() throws -> AidenBotRoutineSchedule {
        let schedule: AidenBotRoutineSchedule =
            switch frequency {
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

/// Profile → Routines: each routine's name, the host's schedule label, and an
/// enabled switch that flips at once, plus "Add routine". A Bot with no routines on a Mac that
/// serves `bot-proactive-v1` also offers "Try a daily check-in".
struct AidenBotRoutinesSection: View {
    @Bindable var coordinator: AidenRemoteCoordinator
    /// The Bot's own machine; nil follows the selected one.
    let machine: String?
    let botID: String
    let canWrite: Bool
    /// Bumped by the profile (pull to refresh, a connection coming up) to
    /// read the routines again.
    var reloadToken = 0

    /// Where the first read stands: the skeleton shows only while it runs.
    enum Phase: Equatable { case loading, loaded, failed }

    @Environment(\.aidenPalette) private var palette
    @State private var routines: [AidenBotRoutine] = []
    /// Switches flipped before the Mac answered, by routine id; the row shows
    /// this value, and it is dropped once the answer (or a failure) lands.
    @State private var pendingEnabled: [String: Bool] = [:]
    @State private var phase: Phase = .loading
    @State private var editing: AidenBotRoutineEditorTarget?
    @State private var modelRoutine: AidenBotRoutine?
    @State private var errorMessage: String?
    @State private var suggestion: AidenBotRoutineSuggestion?

    @Environment(\.aidenUIFontSize) private var uiFontSize
    @ScaledMetric(relativeTo: .body) private var iconPercent: CGFloat = 100

    var body: some View {
        AidenSettingsSection("Routines", footer: errorMessage.map { "\($0)" }) {
            if phase == .loading, routines.isEmpty {
                AidenSkeletonRow(showsSubtitle: true)
            }
            ForEach(routines) { routine in
                row(routine)
            }
            if routines.isEmpty, let suggestion {
                AidenSettingsRow(
                    icon: "calendar.badge.clock",
                    title: "\(AidenBotRoutinesCopy.tryDailyCheckIn)",
                    subtitle: "\(suggestion.label)",
                    accessory: .chevron,
                    disabledReason: nil,
                    action: canWrite ? { editing = .suggestion(suggestion) } : nil
                )
            }
            switch phase {
            case .loaded:
                AidenSettingsRow(
                    icon: "plus",
                    title: "Add routine",
                    action: canWrite ? { editing = .new } : nil
                )
            case .failed where routines.isEmpty:
                AidenSettingsRow(
                    icon: "arrow.clockwise",
                    title: "Try again",
                    action: { Task { await load() } }
                )
            case .loading, .failed:
                EmptyView()
            }
        }
        .task(id: AidenBotRoutinesLoadKey(botID: botID, reloadToken: reloadToken)) { await load() }
        .sheet(item: $modelRoutine) { routine in
            AidenBotRoutineModelsView(coordinator: coordinator, machine: machine, botID: botID, routineID: routine.id)
        }
        .sheet(item: $editing) { target in
            AidenBotRoutineEditorView(
                coordinator: coordinator,
                machine: machine,
                botID: botID,
                routine: target.routine,
                prefill: target.prefill
            ) { change in
                switch change {
                case .saved(let routine):
                    routines.removeAll { $0.id == routine.id }
                    routines.append(routine)
                    persistRoutines(routines)
                case .deleted(let id):
                    routines.removeAll { $0.id == id }
                    persistRoutines(routines)
                case .stale(let message):
                    Task {
                        await load()
                        errorMessage = message
                    }
                }
            }
        }
    }

    /// The row opens the routine; its switch turns it on or off in place.
    private func row(_ routine: AidenBotRoutine) -> some View {
        let isOn = Binding(
            get: { pendingEnabled[routine.id] ?? routine.enabled },
            set: { enabled in
                // Flipped in the setter itself, so the switch never bounces for a frame.
                guard pendingEnabled[routine.id] == nil else { return }
                pendingEnabled[routine.id] = enabled
                Task { await setEnabled(routine, enabled) }
            }
        )
        let offersModel = coordinator.botServer(on: machine)?.supportsBotRoutineModels == true
        return HStack(spacing: 0) {
            AidenSettingsRow(
                icon: AidenBotProfileGlance.routineSymbol(routine.schedule),
                title: "\(routine.name)",
                subtitle: "\(routine.label)",
                action: canWrite ? { editing = .existing(routine) } : nil
            )
            Toggle(routine.name, isOn: isOn)
                .aidenSwitchStyle()
                .labelsHidden()
                .disabled(!canWrite || pendingEnabled[routine.id] != nil)
                .padding(.trailing, AidenSettingsTokens.rowHPadding)
        }
        .contextMenu {
            if canWrite {
                Button("Edit", systemImage: "pencil") { editing = .existing(routine) }
            }
            if offersModel {
                Button("Model", systemImage: "slider.horizontal.3") { modelRoutine = routine }
            }
        }
        .accessibilityActions {
            if offersModel {
                Button("Model for \(routine.name)") { modelRoutine = routine }
            }
        }
        // The row and its switch together are the card's row.
        .aidenSeparatorInset(
            AidenSettingsTokens.separatorInset(
                iconColumn: AidenSettingsTokens.iconColumnWidth(uiFontSize: uiFontSize, percent: iconPercent)
            ))
    }

    @MainActor
    private func persistRoutines(_ value: [AidenBotRoutine]) {
        guard let context = try? coordinator.botContext(on: machine) else { return }
        coordinator.readSnapshotCache.enqueueSave(
            value,
            key: AidenReadSnapshotKey.botRoutines(botId: botID),
            instanceId: context.instanceId,
            deviceId: context.deviceId
        )
    }

    @MainActor
    private func load() async {
        // Saved routines stay on screen while a read runs; only a cold one shimmers.
        if phase == .failed, routines.isEmpty { phase = .loading }
        if let context = try? coordinator.botContext(on: machine), routines.isEmpty,
            let cached = await coordinator.readSnapshotCache.load(
                [AidenBotRoutine].self,
                key: AidenReadSnapshotKey.botRoutines(botId: botID),
                instanceId: context.instanceId,
                deviceId: context.deviceId
            ),
            coordinator.holds(context), !Task.isCancelled, routines.isEmpty
        {
            routines = cached.payload
            phase = .loaded
        }
        guard let context = try? coordinator.botContext(on: machine),
            let client = try? coordinator.remoteClient(for: context)
        else {
            if phase != .loaded { phase = .failed }
            errorMessage = "Connect to your computer to see routines."
            return
        }
        do {
            let loaded = try await client.botRoutines(botId: botID)
            guard coordinator.holds(context), !Task.isCancelled else { return }
            routines = loaded
            phase = .loaded
            errorMessage = nil
            persistRoutines(loaded)
            suggestion = await aidenBotRoutineSuggestion(
                routines: loaded,
                hostFeatures: coordinator.botServer(on: machine)?.features,
                load: { try await client.botRoutineSuggestions(botId: botID) }
            )
        } catch is CancellationError {
            return
        } catch {
            if await coordinator.handleCredentialRevocation(error, context: context) { return }
            guard coordinator.holds(context), !Task.isCancelled else { return }
            // Routines already shown stay usable; with none, Try again reads them once more.
            if phase != .loaded { phase = .failed }
            errorMessage = "Routines couldn’t be loaded."
        }
    }

    /// The switch flips at once and stays put while the Mac answers; a failure
    /// puts it back and says so.
    @MainActor
    /// Sends the flip `pendingEnabled` already shows; the stored routine takes over once the Mac answers.
    private func setEnabled(_ routine: AidenBotRoutine, _ enabled: Bool) async {
        defer { pendingEnabled[routine.id] = nil }
        guard let context = try? coordinator.botContext(on: machine),
            let client = try? coordinator.remoteClient(for: context),
            let request = try? AidenBotRoutineUpdateRequest(enabled: enabled)
        else { return }
        do {
            let updated = try await client.updateBotRoutine(
                botId: botID,
                routineId: routine.id,
                revision: routine.revision,
                request: request
            )
            guard coordinator.holds(context), let index = routines.firstIndex(where: { $0.id == updated.id }) else {
                return
            }
            routines[index] = updated
            persistRoutines(routines)
        } catch is CancellationError {
            return
        } catch {
            let failure = AidenBotRoutineFailure(error)
            await load()
            errorMessage = failure.needsReload ? failure.message : "That change wasn’t saved. Please try again."
        }
    }
}

/// What re-reads the routines: another Bot, or the profile asking again.
private struct AidenBotRoutinesLoadKey: Hashable {
    let botID: String
    let reloadToken: Int
}

/// The suggestion to offer: only for a Bot with no routines, only when the
/// Mac serves `bot-proactive-v1`, and nothing when the lookup fails.
func aidenBotRoutineSuggestion(
    routines: [AidenBotRoutine],
    hostFeatures: [String]?,
    load: () async throws -> [AidenBotRoutineSuggestion]
) async -> AidenBotRoutineSuggestion? {
    guard routines.isEmpty,
        AidenBotHostFeature.isAdvertised(AidenBotHostFeature.proactive, by: hostFeatures)
    else { return nil }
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
        case .existing(let routine): routine.id
        case .suggestion(let suggestion): "suggestion-\(suggestion.id)"
        }
    }

    var routine: AidenBotRoutine? {
        if case .existing(let routine) = self { return routine }
        return nil
    }

    var prefill: AidenBotRoutineDraft? {
        if case .suggestion(let suggestion) = self { return AidenBotRoutineDraft(suggestion: suggestion) }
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
        if case AidenRemoteClientError.server(let status, let body) = error {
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
        case .other(let message): message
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
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save") { Task { await save() } }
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
            let client = try? coordinator.remoteClient(for: context)
        else { return }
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
            let client = try? coordinator.remoteClient(for: context)
        else { return }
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
