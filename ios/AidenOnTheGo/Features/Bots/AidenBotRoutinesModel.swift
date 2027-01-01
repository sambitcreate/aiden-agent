import Foundation
import Observation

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
    /// Switches flipped before the Mac answered, by routine id.
    private var flips: [String: Bool] = [:]

    @ObservationIgnored private let coordinator: AidenRemoteCoordinator
    @ObservationIgnored private var list = AidenBotRoutinesMachine()

    init(coordinator: AidenRemoteCoordinator, machine: String?, botID: String) {
        self.coordinator = coordinator
        self.machine = machine
        self.botID = botID
    }

    /// How many there are, once known.
    var count: Int? { phase == .loaded ? routines.count : nil }

    func isOn(_ routine: AidenBotRoutine) -> Bool { flips[routine.id] ?? routine.enabled }
    func isSwitching(_ routine: AidenBotRoutine) -> Bool { flips[routine.id] != nil }

    func apply(_ change: AidenBotRoutineChange) {
        let effects = switch change {
        case let .saved(routine): send(.saved(routine))
        case let .deleted(id): send(.deleted(id: id))
        case let .stale(message): send(.outdated(message))
        }
        Task { await run(effects) }
    }

    func load() async {
        await run(send(.asked))
    }

    /// The switch flips now and stays put while the Mac answers; a failure puts
    /// it back and says so. The task is false only when the Mac refused it.
    func setEnabled(_ routine: AidenBotRoutine, _ enabled: Bool) -> Task<Bool, Never>? {
        guard case .send(let current, let on)? = send(.flipped(id: routine.id, on: enabled)).first else { return nil }
        return Task { await flip(current, on) }
    }

    private func send(_ event: AidenBotRoutinesMachine.Event) -> [AidenBotRoutinesMachine.Effect] {
        let effects = list.handle(event)
        let phase: Phase = switch list.state {
        case .cold: .loading
        case .loaded: .loaded
        case .failed: .failed
        }
        if self.phase != phase { self.phase = phase }
        if routines != list.routines { routines = list.routines }
        if flips != list.flips { flips = list.flips }
        if errorMessage != list.message { errorMessage = list.message }
        return effects
    }

    private func run(_ effects: [AidenBotRoutinesMachine.Effect]) async {
        for effect in effects {
            switch effect {
            case .read(let token): await read(token)
            case .keep(let routines): keep(routines)
            // Sent by `setEnabled`, which hands its answer back.
            case .send: break
            }
        }
    }

    private func keep(_ routines: [AidenBotRoutine]) {
        guard let context = try? coordinator.botContext(on: machine) else { return }
        coordinator.readSnapshotCache.enqueueSave(
            routines,
            key: AidenReadSnapshotKey.botRoutines(botId: botID),
            instanceId: context.instanceId,
            deviceId: context.deviceId
        )
    }

    private func read(_ token: AidenBotRoutinesMachine.Token) async {
        guard let context = try? coordinator.botContext(on: machine) else {
            return await run(send(.failed(token, "Connect to your computer to see routines.")))
        }
        // Saved routines stay on screen while a read runs; only a cold one shimmers.
        if routines.isEmpty,
           let cached = await coordinator.readSnapshotCache.load(
               [AidenBotRoutine].self,
               key: AidenReadSnapshotKey.botRoutines(botId: botID),
               instanceId: context.instanceId,
               deviceId: context.deviceId
           ),
           coordinator.holds(context) {
            await run(send(.savedCopy(token, cached.payload)))
        }
        guard let client = try? coordinator.remoteClient(for: context) else {
            return await run(send(.failed(token, "Connect to your computer to see routines.")))
        }
        do {
            let loaded = try await client.botRoutines(botId: botID)
            guard coordinator.holds(context), !Task.isCancelled else {
                return await run(send(.stopped(token)))
            }
            await run(send(.loaded(token, loaded)))
            let suggested = await aidenBotRoutineSuggestion(
                routines: routines,
                hostFeatures: coordinator.botServer(on: machine)?.features,
                load: { try await client.botRoutineSuggestions(botId: botID) }
            )
            guard coordinator.holds(context), !Task.isCancelled else { return }
            if suggestion != suggested { suggestion = suggested }
        } catch {
            if aidenIsCancellation(error) { return await run(send(.stopped(token))) }
            if await coordinator.handleCredentialRevocation(error, context: context) {
                return await run(send(.stopped(token)))
            }
            guard coordinator.holds(context), !Task.isCancelled else {
                return await run(send(.stopped(token)))
            }
            // Routines already shown stay usable; with none, Try again reads them once more.
            await run(send(.failed(token, "Routines couldn’t be loaded.")))
        }
    }

    private func flip(_ routine: AidenBotRoutine, _ enabled: Bool) async -> Bool {
        guard let context = try? coordinator.botContext(on: machine),
              let client = try? coordinator.remoteClient(for: context),
              let request = try? AidenBotRoutineUpdateRequest(enabled: enabled) else {
            await run(send(.flipStopped(id: routine.id)))
            return true
        }
        do {
            let updated = try await client.updateBotRoutine(
                botId: botID,
                routineId: routine.id,
                revision: routine.revision,
                request: request
            )
            await run(send(coordinator.holds(context) ? .flipSaved(id: routine.id, updated) : .flipStopped(id: routine.id)))
            return true
        } catch {
            if aidenIsCancellation(error) {
                await run(send(.flipStopped(id: routine.id)))
                return true
            }
            if await coordinator.handleCredentialRevocation(error, context: context) {
                await run(send(.flipStopped(id: routine.id)))
                return true
            }
            guard coordinator.holds(context) else {
                await run(send(.flipStopped(id: routine.id)))
                return true
            }
            let failure = AidenBotRoutineFailure(error)
            let effects = send(.flipFailed(
                id: routine.id,
                failure.needsReload ? failure.message : "That change wasn’t saved. Please try again."
            ))
            // The switch is back already; what the Mac holds now can take its time.
            Task { await run(effects) }
            return false
        }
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

enum AidenBotRoutineChange {
    case saved(AidenBotRoutine)
    case deleted(String)
    /// The routine changed or vanished on the Mac; the list must reload.
    case stale(String?)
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
