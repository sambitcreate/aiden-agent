import Foundation
import Observation

/// Saves or deletes one routine for its editor. The draft stays the view's.
@MainActor
@Observable
final class AidenBotRoutineEditorModel {
    let botID: String
    /// The Bot's own machine; nil follows the selected one.
    let machine: String?
    /// Nil for a new one.
    let routine: AidenBotRoutine?

    private(set) var isBusy = false
    private(set) var message: String?
    /// The page has nothing left to do, and why.
    private(set) var ending: Ending?
    var isDone: Bool { ending != nil }

    enum Ending: Equatable {
        case unchanged, saved, deleted
        /// It changed or went on the computer, so this copy is no use any more.
        case outdated
    }

    @ObservationIgnored private let coordinator: AidenRemoteCoordinator
    @ObservationIgnored private let onChange: (AidenBotRoutineChange) -> Void
    @ObservationIgnored private var saving = AidenBotRoutineSaveMachine()
    @ObservationIgnored private var landed: Ending = .outdated

    init(
        coordinator: AidenRemoteCoordinator,
        machine: String?,
        botID: String,
        routine: AidenBotRoutine?,
        onChange: @escaping (AidenBotRoutineChange) -> Void
    ) {
        self.coordinator = coordinator
        self.machine = machine
        self.botID = botID
        self.routine = routine
        self.onChange = onChange
    }

    func save(_ draft: AidenBotRoutineDraft) async {
        if let routine {
            do {
                guard let request = try draft.updateRequest(comparedTo: routine) else {
                    ending = .unchanged
                    return
                }
                await run(send(.updateAsked(request)))
            } catch {
                message = "Check the routine’s name, instructions and schedule, then try again."
            }
        } else {
            do {
                let request = try draft.createRequest()
                await run(send(.createAsked(request, newKey: UUID())))
            } catch {
                message = "Check the routine’s name, instructions and schedule, then try again."
            }
        }
    }

    func delete() async { await run(send(.deleteAsked)) }
    func dismissMessage() { _ = send(.messageDismissed) }

    private func send(_ event: AidenBotRoutineSaveMachine.Event) -> [AidenBotRoutineSaveMachine.Effect] {
        let effects = saving.handle(event)
        if isBusy != saving.isBusy { isBusy = saving.isBusy }
        if message != saving.message { message = saving.message }
        return effects
    }

    private func run(_ effects: [AidenBotRoutineSaveMachine.Effect]) async {
        for effect in effects {
            switch effect {
            case .create(let attempt):
                await settle { client in
                    .saved(try await client.createBotRoutine(botId: self.botID, request: attempt.request, idempotencyKey: attempt.key))
                }
            case .update(let request):
                guard let routine else { break }
                await settle { client in
                    .saved(try await client.updateBotRoutine(
                        botId: self.botID, routineId: routine.id, revision: routine.revision, request: request
                    ))
                }
            case .delete:
                guard let routine else { break }
                await settle { client in
                    try await client.deleteBotRoutine(botId: self.botID, routineId: routine.id, revision: routine.revision)
                    return .deleted(routine.id)
                }
            case .reread(let why): onChange(.stale(why))
            case .close: ending = landed
            }
        }
    }

    private func settle(_ request: (AidenRemoteClient) async throws -> AidenBotRoutineChange) async {
        var capturedContext: AidenRemoteRequestContext?
        do {
            let context = try coordinator.botContext(on: machine)
            capturedContext = context
            let change = try await request(coordinator.remoteClient(for: context))
            guard coordinator.holds(context), !Task.isCancelled else {
                return await run(send(.stopped))
            }
            if case .deleted = change { landed = .deleted } else { landed = .saved }
            onChange(change)
            await run(send(.landed))
        } catch {
            if aidenIsCancellation(error) { return await run(send(.stopped)) }
            if let context = capturedContext {
                if await coordinator.handleCredentialRevocation(error, context: context) {
                    return await run(send(.stopped))
                }
                guard coordinator.holds(context) else {
                    return await run(send(.stopped))
                }
            }
            let failure = AidenBotRoutineFailure(error)
            // Retrying a change with the same revision can only fail again.
            if routine != nil, failure.needsReload { return await run(send(.outdated(failure.message))) }
            await run(send(.failed(failure.message, mayHaveArrived: aidenBotSessionFailureIsAmbiguous(error))))
        }
    }
}
