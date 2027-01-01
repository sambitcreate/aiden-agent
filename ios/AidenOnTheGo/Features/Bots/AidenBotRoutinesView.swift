import SwiftUI

enum AidenBotRoutinesCopy {
    static let tryDailyCheckIn = "Try a daily check-in"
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
