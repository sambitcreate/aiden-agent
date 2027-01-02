import Foundation
import Observation

/// The Add provider form's save. It compares each Save with the last one sent,
/// so it holds that form, key and all, until the sheet is done with it.
@MainActor
@Observable
final class AidenProviderCreationForm {
    typealias Sender = @MainActor (AidenProviderCreation, UUID) async throws -> Void

    private(set) var isSaving = false
    private(set) var message: String?
    /// Nil until the sheet is done; then whether a provider was added.
    private(set) var saved: Bool?

    @ObservationIgnored private var machine = AidenProviderCreationMachine()
    @ObservationIgnored private var sent: AidenProviderCreation?
    /// Called once the API key must go from the form.
    @ObservationIgnored var forgetKey: () -> Void = {}

    static let notConnected = String(localized: "Connect to your paired computer, then save again. Nothing was sent.")
    static let failed = String(localized: "Couldn't save the provider. Check the connection details and try again.")

    /// `sender` is nil when there is no computer to send the form to.
    func save(_ form: AidenProviderCreation, with sender: Sender?) async {
        guard form.isValid, !isSaving else { return }
        guard let sender else {
            handle(.cannotSend(Self.notConnected))
            return
        }
        for case .send(let key) in handle(.save(sameForm: form == sent, freshKey: UUID())) {
            sent = form
            do {
                try await sender(form, key)
                handle(.saved(key))
            } catch {
                handle(.failed(key, Self.failed))
            }
        }
    }

    func leave() { handle(.leave) }

    @discardableResult
    private func handle(_ event: AidenProviderCreationMachine.Event) -> [AidenProviderCreationMachine.Effect] {
        let effects = machine.handle(event)
        if effects.contains(.forgetForm) {
            sent = nil
            forgetKey()
        }
        if isSaving != machine.isSaving { isSaving = machine.isSaving }
        if message != machine.message { message = machine.message }
        if case .finished(let saved) = machine.state, self.saved != saved { self.saved = saved }
        return effects
    }
}
