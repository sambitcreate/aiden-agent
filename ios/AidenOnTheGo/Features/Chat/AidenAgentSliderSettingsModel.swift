import Foundation
import Observation

/// What Settings → Agent Slider shows of the paired computer's slider.
@MainActor
@Observable
final class AidenAgentSliderSettingsModel {
    /// One read of the computer's models, made over the connection of that moment.
    struct Source {
        let read: () async throws -> AidenModelCatalog
        /// False once that connection was replaced, when its answer says nothing.
        let isCurrent: () -> Bool
    }

    private(set) var catalog: AidenModelCatalog?
    private(set) var errorMessage: String?
    /// The computer `phase` is about.
    @ObservationIgnored private var instanceId: String?
    @ObservationIgnored private var phase = AidenReadPhase<AidenModelCatalog>()

    static let notConnected = String(localized: "Connect to your paired computer.")
    static let couldNotLoad = String(localized: "Couldn't load the Agent Slider from your computer.")

    /// Reads `instanceId`'s slider. Another read of the same computer keeps the
    /// stops on screen; only another computer's starts from nothing.
    func load(instanceId: String?, source: () -> Source?) async {
        if self.instanceId != instanceId { phase.clear() }
        self.instanceId = instanceId
        let token = phase.begin()
        publish()
        defer {
            phase.cancel(token)
            publish()
        }
        guard let source = source() else {
            phase.fail(token, Self.notConnected)
            return
        }
        do {
            let value = try await source.read()
            guard source.isCurrent(), !Task.isCancelled else { return }
            phase.finish(token, value)
        } catch {
            guard source.isCurrent(), !Task.isCancelled else { return }
            phase.fail(token, Self.couldNotLoad)
        }
    }

    private func publish() {
        if catalog != phase.value { catalog = phase.value }
        let failure = phase.isLoading ? nil : phase.failure
        if errorMessage != failure { errorMessage = failure }
    }
}
