import SwiftUI

/// A name-only host directory also reaches existing URL/script event routines.
struct AidenBotRoutineModelDirectoryView: View {
    @Bindable var coordinator: AidenRemoteCoordinator
    /// The Bot's own machine; nil follows the selected one.
    let machine: String?
    let botID: String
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
        List {
            if isOffered, let routines {
                if routines.isEmpty, !list.isLoading, list.failure == nil {
                    ContentUnavailableView("No routines yet", systemImage: "calendar.badge.clock", description: Text("Create a routine or watch first. New routines inherit the Bot model."))
                }
                ForEach(routines) { routine in
                    Button { selected = routine } label: {
                        VStack(alignment: .leading, spacing: 4) {
                            Text(routine.name)
                            Text(routine.kind.rawValue.capitalized).font(.footnote).foregroundStyle(.secondary)
                        }
                    }.accessibilityHint("Opens model choices and recent run facts")
                }
            }
            if list.isLoading {
                ProgressView("Loading routines")
            } else if let failure = list.failure {
                Text(failure)
                Button("Try again") { Task { await load() } }
            }
        }
        .navigationTitle("Routine models")
        .sheet(item: $selected) { routine in AidenBotRoutineModelsView(coordinator: coordinator, machine: machine, botID: botID, routineID: routine.id) }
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
