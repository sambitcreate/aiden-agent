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
    /// The computer `catalog` came from.
    @ObservationIgnored private var loadedInstanceId: String?

    static let notConnected = String(localized: "Connect to your paired computer.")
    static let couldNotLoad = String(localized: "Couldn't load the Agent Slider from your computer.")

    /// Reads `instanceId`'s slider. Another read of the same computer keeps the
    /// stops on screen; only another computer's starts from nothing.
    func load(instanceId: String?, source: () -> Source?) async {
        if loadedInstanceId != instanceId { catalog = nil }
        loadedInstanceId = instanceId
        errorMessage = nil
        guard let source = source() else {
            errorMessage = Self.notConnected
            return
        }
        do {
            let value = try await source.read()
            guard source.isCurrent(), !Task.isCancelled else { return }
            catalog = value
            errorMessage = nil
        } catch {
            guard source.isCurrent(), !Task.isCancelled else { return }
            errorMessage = Self.couldNotLoad
        }
    }
}
