import SwiftUI

enum AidenBotRoutinesCopy {
    static let tryDailyCheckIn = "Try a daily check-in"

    static func footer(botName: String) -> String {
        "\(botName) does these without being asked. You can also ask for one in chat."
    }
}

/// Profile → Routines: what the Bot does by itself, when, how the last run went,
/// and a switch that flips at once. A Bot with no routines on a Mac that serves
/// `bot-proactive-v1` also offers "Try a daily check-in".
struct AidenBotRoutinesPage: View {
    @Bindable var coordinator: AidenRemoteCoordinator
    let model: AidenBotRoutinesModel
    let botName: String
    /// False on a Mac that serves only the routines' models.
    let showsRoutines: Bool
    let canWrite: Bool

    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?
    @State private var editing: AidenBotRoutineEditorTarget?
    @State private var modelRoutine: AidenBotRoutine?

    private var offersModels: Bool { coordinator.botServer(on: model.machine)?.supportsBotRoutineModels == true }

    var body: some View {
        AidenLargeTitlePage("Routines") {
            if showsRoutines {
                VStack(alignment: .leading, spacing: AidenSpacing.s) {
                    routines
                    notes
                }
                .aidenAnimation(.settle, value: model.routines.map(\.id))
                .aidenAnimation(.fade, value: model.phase)
                .aidenAnimation(.change, value: model.errorMessage)
            }
            if showsActions {
                AidenGroupedCard { actions }
                    .aidenAnimation(.fade, value: model.phase)
            }
        }
        .refreshable { await model.load() }
        .sheet(item: $modelRoutine) { routine in
            AidenBotRoutineModelsView(
                coordinator: coordinator, machine: model.machine, botID: model.botID, botName: botName, routineID: routine.id
            )
        }
        .navigationDestination(item: $editing) { target in
            AidenBotRoutineEditorView(
                coordinator: coordinator,
                machine: model.machine,
                botID: model.botID,
                botName: botName,
                routine: target.routine,
                prefill: target.prefill,
                onChange: model.apply
            )
        }
    }

    @ViewBuilder
    private var routines: some View {
        if model.routines.isEmpty {
            if model.phase == .loading {
                AidenGroupedCard {
                    AidenSkeletonRow(showsIcon: false)
                    AidenSkeletonRow(showsIcon: false, titleWidth: 0.4)
                }
                .accessibilityElement(children: .ignore)
                .accessibilityLabel("Loading routines")
            }
        } else {
            AidenGroupedCard {
                ForEach(model.routines) { routine in
                    row(routine)
                        .transition(.opacity)
                }
            }
        }
    }

    @ViewBuilder
    private var notes: some View {
        if let error = model.errorMessage {
            AidenBotPageNote(error, tone: .danger)
                .transition(.aidenArrive(reduceMotion: reduceMotion))
        }
        if model.phase == .loaded || !model.routines.isEmpty {
            AidenBotPageNote(
                model.routines.isEmpty
                    ? "Nothing yet. A routine is something \(botName) does at a set time, without being asked. You can also ask for one in chat."
                    : AidenBotRoutinesCopy.footer(botName: botName)
            )
        }
    }

    private var canRetry: Bool { showsRoutines && model.phase == .failed && model.routines.isEmpty }
    private var canAdd: Bool { showsRoutines && model.phase == .loaded && canWrite }
    private var showsActions: Bool { canRetry || canAdd || offersModels }

    @ViewBuilder
    private var actions: some View {
        if canRetry {
            AidenSettingsRow(title: "Try again", action: { Task { await model.load() } })
        }
        if canAdd {
            AidenSettingsRow(title: "Add routine", accessory: .chevron, action: { editing = .new })
            if model.routines.isEmpty, let suggestion = model.suggestion {
                AidenSettingsRow(
                    title: "\(AidenBotRoutinesCopy.tryDailyCheckIn)",
                    subtitle: "\(suggestion.label)",
                    accessory: .chevron,
                    action: { editing = .suggestion(suggestion) }
                )
            }
        }
        if offersModels {
            NavigationLink {
                AidenBotRoutineModelDirectoryView(
                    coordinator: coordinator, machine: model.machine, botID: model.botID, botName: botName
                )
            } label: {
                AidenSettingsRow(title: "Models", subtitle: "Also for watches and routines an event starts", accessory: .chevron)
            }
            .buttonStyle(AidenSettingsRowButtonStyle())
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
                subtitle: secondLine(routine),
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

    private func secondLine(_ routine: AidenBotRoutine) -> LocalizedStringKey {
        guard let run = routine.lastRun(now: Date()) else { return "\(routine.label)" }
        let words = Text(verbatim: run.text).foregroundStyle(Color(aidenHex: run.tone.textHex(palette)))
        return "\(routine.label) · \(words)"
    }
}

enum AidenBotRoutineEditorTarget: Identifiable, Hashable {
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

    static func == (first: Self, second: Self) -> Bool { first.id == second.id }
    func hash(into hasher: inout Hasher) { hasher.combine(id) }

    var routine: AidenBotRoutine? {
        if case let .existing(routine) = self { return routine }
        return nil
    }

    var prefill: AidenBotRoutineDraft? {
        if case let .suggestion(suggestion) = self { return AidenBotRoutineDraft(suggestion: suggestion) }
        return nil
    }
}
