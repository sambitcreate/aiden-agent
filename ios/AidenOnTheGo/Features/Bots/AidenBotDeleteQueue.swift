import Foundation
import Observation

/// Deletes Bots the moment the person confirms (R15): the Bot leaves the
/// list at once and the delete goes to its Mac after. When the Mac refuses,
/// the Bot comes back where it was and the person is told; nothing is lost,
/// because nothing was removed on this phone before the Mac agreed.
@MainActor
@Observable
final class AidenBotDeleteQueue {
    /// One Bot on one machine.
    struct Key: Hashable, Sendable {
        let instanceId: String
        let botID: String
    }

    /// Shared by the Bots list and every Profile, so a Bot deleted from its
    /// Profile is already gone from the list the Profile closes onto.
    static let shared = AidenBotDeleteQueue()

    /// Bots on their way out (or gone): the list leaves them out.
    private(set) var hidden: Set<Key> = []
    /// A delete the Mac refused, for the list to say so.
    var failure: String?

    @ObservationIgnored private var inFlight: Set<Key> = []

    init() {}

    func isHidden(_ botID: String, on instanceId: String?) -> Bool {
        guard let instanceId else { return hidden.contains { $0.botID == botID } }
        return hidden.contains(Key(instanceId: instanceId, botID: botID))
    }

    func isDeleting(_ key: Key) -> Bool { inFlight.contains(key) }

    /// Hides the Bot now and runs `operation`, the delete on its Mac. Returns
    /// true once the Mac deleted it. A second delete of a Bot already on its
    /// way out does nothing and returns false. On failure the Bot shows again
    /// and `failure` names it; a cancelled delete just shows it again.
    @discardableResult
    func delete(
        _ key: Key,
        name: String,
        operation: @escaping @MainActor () async throws -> Void
    ) async -> Bool {
        guard !inFlight.contains(key) else { return false }
        inFlight.insert(key)
        hidden.insert(key)
        defer { inFlight.remove(key) }
        do {
            try await operation()
            return true
        } catch is CancellationError {
            hidden.remove(key)
            return false
        } catch {
            hidden.remove(key)
            failure = AidenBotDeleteQueue.failureMessage(botName: name)
            return false
        }
    }

    /// Starts `delete` without waiting on it, for a page that closes at once.
    func deleteInBackground(
        _ key: Key,
        name: String,
        operation: @escaping @MainActor () async throws -> Void,
        then completion: @escaping @MainActor (Bool) -> Void = { _ in }
    ) {
        Task { @MainActor in
            completion(await delete(key, name: name, operation: operation))
        }
    }

    static func failureMessage(botName: String) -> String {
        let name = botName.trimmingCharacters(in: .whitespacesAndNewlines)
        return "\(name) wasn’t deleted. Please try again."
    }
}

extension AidenRemoteCoordinator {
    /// The delete queue's key for a Bot on `machine` (nil: the selected one).
    func botDeleteKey(botID: String, machine: String?) -> AidenBotDeleteQueue.Key {
        let instanceId = machine ?? (try? botContext(on: nil).instanceId) ?? defaultInstanceId ?? ""
        return AidenBotDeleteQueue.Key(instanceId: instanceId, botID: botID)
    }
}
