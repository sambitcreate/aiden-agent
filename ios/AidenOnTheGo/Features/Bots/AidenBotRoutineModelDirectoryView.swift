import SwiftUI

/// A name-only host directory also reaches existing URL/script event routines.
struct AidenBotRoutineModelDirectoryView: View {
    @Bindable var coordinator: AidenRemoteCoordinator
    /// The Bot's own machine; nil follows the selected one.
    let machine: String?
    let botID: String
    let botName: String
    @State private var selected: AidenRoutineModelDirectory.Routine?
    @State private var list = AidenReadPhase<Directory>()

    /// Routines of one pairing are never shown under another.
    private struct Directory: Equatable, Sendable {
        let routines: [AidenRoutineModelDirectory.Routine]
        let context: AidenRemoteRequestContext
    }

    private var routines: [AidenRoutineModelDirectory.Routine]? {
        list.value.flatMap { coordinator.holds($0.context) ? $0.routines : nil }
    }

    private var isOffered: Bool { coordinator.botServer(on: machine)?.supportsBotRoutineModels == true }

    var body: some View {
        AidenLargeTitlePage("Models") {
            if isOffered, let routines, !routines.isEmpty {
                AidenGroupedCard(footer: "The model each one runs on. New ones use the same as \(botName).") {
                    ForEach(routines) { routine in
                        AidenSettingsRow(
                            title: "\(routine.name)", subtitle: "\(routine.kind.rawValue.capitalized)", accessory: .chevron,
                            action: { selected = routine }
                        )
                        .accessibilityHint("Opens model choices and recent run facts")
                    }
                }
            } else if list.isLoading {
                AidenGroupedCard {
                    AidenSkeletonRow(showsIcon: false)
                    AidenSkeletonRow(showsIcon: false, titleWidth: 0.4)
                }
                .accessibilityElement(children: .ignore)
                .accessibilityLabel("Loading routines")
            } else if list.failure == nil, routines != nil {
                AidenPlainNotice(
                    "No routines yet", message: "Create a routine or watch first. New ones use the same model as \(botName)."
                )
                .padding(.top, AidenSpacing.xxxl)
            }
            if !list.isLoading, let failure = list.failure {
                AidenPlainNotice("\(failure)") {
                    Button("Try Again") { Task { await load() } }
                        .buttonStyle(AidenCapsuleButtonStyle(kind: .soft))
                }
                .padding(.top, routines == nil ? AidenSpacing.xxxl : 0)
            }
        }
        .aidenAnimation(.fade, value: list.isLoading)
        .sheet(item: $selected) { routine in
            AidenBotRoutineModelsView(
                coordinator: coordinator, machine: machine, botID: botID, botName: botName, routineID: routine.id
            )
        }
        .task { await load() }
        .refreshable { await load() }
    }

    private func load() async {
        let token = list.begin()
        guard isOffered, let context = try? coordinator.botContext(on: machine),
              let client = try? coordinator.remoteClient(for: context) else {
            list.fail(token, "Connect to a computer that supports routine model choices.")
            return
        }
        do {
            let directory = try await client.routineModelDirectory(botId: botID)
            guard coordinator.holds(context) else {
                list.cancel(token)
                return
            }
            list.finish(token, Directory(routines: directory.routines, context: context))
        } catch {
            if aidenIsCancellation(error) || !coordinator.holds(context) {
                list.cancel(token)
            } else {
                list.fail(token, "Routines couldn’t be loaded.")
            }
        }
    }
}
