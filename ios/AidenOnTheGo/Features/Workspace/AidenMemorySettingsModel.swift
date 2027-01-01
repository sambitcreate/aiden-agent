import Foundation
import Observation

/// The memory switch's route on the paired computer.
protocol AidenMemorySettingsTransport: Sendable {
    func memorySettings() async throws -> AidenMemorySettings
    func updateMemorySettings(revision: String, enabled: Bool) async throws -> AidenMemorySettings
}

extension AidenRemoteClient: AidenMemorySettingsTransport {}

/// Settings' Memory switch. It belongs to one computer at a time: another
/// computer starts from the loading switch, and the same one keeps its value
/// on screen while it is read again. A flip shows at once and is saved on a
/// task the page doesn't own, so leaving Settings never cancels it; only the
/// computer's refusal puts the switch back.
@MainActor
@Observable
final class AidenMemorySettingsModel {
    private(set) var settings: AidenMemorySettings?
    /// The value being saved, shown in place of `settings` until the computer answers.
    private(set) var pendingEnabled: Bool?
    private(set) var errorMessage: String?

    @ObservationIgnored private var machine = AidenMemorySwitchMachine()

    static let notConnected = String(localized: "Connect to your paired computer to change memory.")

    /// What the switch shows: the value being saved, else the computer's, else nil while loading.
    var isOn: Bool? { pendingEnabled ?? settings?.enabled }

    /// Reads `computerId`'s switch. Without a transport the computer can't be asked.
    func load(computerId: String?, transport: (any AidenMemorySettingsTransport)?) async {
        send(.open(computerId))
        guard let transport else {
            send(.notConnected(Self.notConnected))
            return
        }
        for case .read(let token) in send(.load) {
            do {
                send(.loaded(token, try await transport.memorySettings()))
            } catch {
                let isOver = aidenIsCancellation(error) || Task.isCancelled
                send(isOver ? .loadCancelled(token) : .loadFailed(token, error.localizedDescription))
            }
        }
    }

    /// Flips the switch at once and saves it. Returns the save, or nil when
    /// nothing was sent (no value yet, a save already running, no change).
    @discardableResult
    func setEnabled(_ enabled: Bool, transport: (any AidenMemorySettingsTransport)?) -> Task<Void, Never>? {
        guard let settings, pendingEnabled == nil, settings.enabled != enabled else { return nil }
        guard let transport else {
            send(.cannotSave(Self.notConnected))
            return nil
        }
        for case .save(let token, let revision, let enabled) in send(.flip(enabled)) {
            // Not tied to the page: pushing a page over Settings or going Back
            // must not cancel a change the switch already shows.
            return Task { @MainActor in
                await self.save(token, revision: revision, enabled: enabled, transport: transport)
            }
        }
        return nil
    }

    private func save(
        _ token: AidenMemorySwitchMachine.Token,
        revision: String,
        enabled: Bool,
        transport: any AidenMemorySettingsTransport
    ) async {
        do {
            send(.saved(token, try await transport.updateMemorySettings(revision: revision, enabled: enabled)))
        } catch let error where aidenIsCancellation(error) {
            // The computer may have saved it or not: ask it rather than guess,
            // and show no error.
            for case .check(let token) in send(.saveUnanswered(token)) {
                send(.checked(token, try? await transport.memorySettings()))
            }
        } catch {
            send(.refused(token, error.localizedDescription))
        }
    }

    @discardableResult
    private func send(_ event: AidenMemorySwitchMachine.Event) -> [AidenMemorySwitchMachine.Effect] {
        let effects = machine.handle(event)
        if settings != machine.settings { settings = machine.settings }
        if pendingEnabled != machine.wanted { pendingEnabled = machine.wanted }
        if errorMessage != machine.message { errorMessage = machine.message }
        return effects
    }
}
