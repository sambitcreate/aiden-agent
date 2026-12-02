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

    /// The computer the state above belongs to.
    @ObservationIgnored private var computerId: String?
    @ObservationIgnored private var hasComputer = false
    /// Bumped when the computer changes: an answer for the old one is dropped.
    @ObservationIgnored private var computerGeneration = 0
    /// Bumped by each write: a read that started before it is older than the write.
    @ObservationIgnored private var writeGeneration = 0
    @ObservationIgnored private(set) var saveTask: Task<Void, Never>?

    static let notConnected = String(localized: "Connect to your paired computer to change memory.")

    /// What the switch shows: the value being saved, else the computer's, else nil while loading.
    var isOn: Bool? { pendingEnabled ?? settings?.enabled }

    /// Reads `computerId`'s switch. Without a transport the computer can't be asked.
    func load(computerId: String?, transport: (any AidenMemorySettingsTransport)?) async {
        adopt(computerId)
        guard let transport else {
            if settings == nil { errorMessage = Self.notConnected }
            return
        }
        let computer = computerGeneration
        let writes = writeGeneration
        do {
            let loaded = try await transport.memorySettings()
            guard computer == computerGeneration, writes == writeGeneration, pendingEnabled == nil else { return }
            settings = loaded
            errorMessage = nil
        } catch {
            guard computer == computerGeneration, !(error is CancellationError), !Task.isCancelled else { return }
            // A failed re-read keeps the value already on screen.
            if settings == nil { errorMessage = error.localizedDescription }
        }
    }

    /// Flips the switch at once and saves it. Returns the save, or nil when
    /// nothing was sent (no value yet, a save already running, no change).
    @discardableResult
    func setEnabled(_ enabled: Bool, transport: (any AidenMemorySettingsTransport)?) -> Task<Void, Never>? {
        guard let current = settings, pendingEnabled == nil, current.enabled != enabled else { return nil }
        guard let transport else {
            errorMessage = Self.notConnected
            return nil
        }
        pendingEnabled = enabled
        errorMessage = nil
        writeGeneration += 1
        let computer = computerGeneration
        // Not tied to the page: pushing a page over Settings or going Back
        // must not cancel a change the switch already shows.
        let task = Task { @MainActor in
            await self.save(enabled, over: current, computer: computer, transport: transport)
        }
        saveTask = task
        return task
    }

    private func save(
        _ enabled: Bool,
        over current: AidenMemorySettings,
        computer: Int,
        transport: any AidenMemorySettingsTransport
    ) async {
        defer { if computer == computerGeneration { saveTask = nil } }
        do {
            let saved = try await transport.updateMemorySettings(revision: current.revision, enabled: enabled)
            guard computer == computerGeneration else { return }
            settings = saved
            pendingEnabled = nil
        } catch is CancellationError {
            // The request stopped before an answer, so the computer may have
            // saved it or not: ask it rather than guess, and show no error.
            guard computer == computerGeneration else { return }
            let fresh = try? await transport.memorySettings()
            guard computer == computerGeneration else { return }
            settings = fresh ?? current
            pendingEnabled = nil
        } catch {
            guard computer == computerGeneration else { return }
            settings = current
            pendingEnabled = nil
            errorMessage = error.localizedDescription
        }
    }

    private func adopt(_ id: String?) {
        guard !hasComputer || id != computerId else { return }
        hasComputer = true
        computerId = id
        computerGeneration += 1
        settings = nil
        pendingEnabled = nil
        errorMessage = nil
        saveTask = nil
    }
}
