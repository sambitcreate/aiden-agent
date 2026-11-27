import Foundation
import Observation

/// Deletes Bots the moment the person confirms (R15): the Bot leaves the
/// list at once and the delete goes to its Mac after. When the Mac refuses,
/// the Bot comes back where it was and the person is told wherever they are;
/// nothing is lost, because nothing was removed on this phone before the Mac
/// agreed.
@MainActor
@Observable
final class AidenBotDeleteQueue {
    /// One Bot on one machine.
    struct Key: Hashable, Sendable {
        let instanceId: String
        let botID: String
    }

    /// How a delete ended.
    enum Outcome: Equatable, Sendable {
        /// The Mac deleted it (or it was already gone).
        case deleted
        /// The same Bot was already on its way out; nothing more was sent.
        case alreadyDeleting
        /// The page that asked went away first; the Bot shows again quietly.
        case cancelled
        /// The Mac refused: the Bot shows again, and this says so.
        case refused(message: String)
    }

    /// Shared by the Bots list, every Profile and every Bot chat, so a Bot
    /// deleted anywhere is already gone from the list the page closes onto.
    static let shared = AidenBotDeleteQueue()

    /// Bots on their way out (or gone): lists leave them out.
    private(set) var hidden: Set<Key> = []

    @ObservationIgnored private var inFlight: Set<Key> = []

    init() {}

    func isDeleting(_ key: Key) -> Bool { inFlight.contains(key) }

    /// `bots` on `instanceId` without those on their way out: what a Bots
    /// list shows.
    func visible(_ bots: [AidenBotSummary], on instanceId: String) -> [AidenBotSummary] {
        guard !hidden.isEmpty else { return bots }
        return bots.filter { !hidden.contains(Key(instanceId: instanceId, botID: $0.id)) }
    }

    /// Hides the Bot now and runs `operation`, the delete on its Mac. A
    /// second delete of a Bot already on its way out does nothing. On a
    /// refusal or a cancel the Bot shows again.
    @discardableResult
    func delete(
        _ key: Key,
        name: String,
        operation: @escaping @MainActor () async throws -> Void
    ) async -> Outcome {
        guard !inFlight.contains(key) else { return .alreadyDeleting }
        inFlight.insert(key)
        hidden.insert(key)
        defer { inFlight.remove(key) }
        do {
            try await operation()
            return .deleted
        } catch is CancellationError {
            hidden.remove(key)
            return .cancelled
        } catch {
            hidden.remove(key)
            return .refused(message: AidenBotDeleteQueue.failureMessage(botName: name))
        }
    }

    /// Starts `delete` without waiting on it, for a page that closes at once.
    /// The page is gone by the time the Mac answers, so a refusal goes to
    /// `report`, which shows it where the person is now.
    func deleteInBackground(
        _ key: Key,
        name: String,
        operation: @escaping @MainActor () async throws -> Void,
        report: @escaping @MainActor (String) -> Void,
        then completion: @escaping @MainActor (Outcome) -> Void = { _ in }
    ) {
        Task { @MainActor in
            let outcome = await delete(key, name: name, operation: operation)
            if case let .refused(message) = outcome { report(message) }
            completion(outcome)
        }
    }

    static func failureMessage(botName: String) -> String {
        let name = botName.trimmingCharacters(in: .whitespacesAndNewlines)
        return "\(name) wasn’t deleted. Please try again."
    }
}

@MainActor
extension AidenRemoteCoordinator {
    /// The machine a delete queue key names for `machine` (nil: the selected one).
    func botDeleteInstanceId(machine: String?) -> String {
        machine ?? (try? botContext(on: nil).instanceId) ?? defaultInstanceId ?? ""
    }

    /// The delete queue's key for a Bot on `machine` (nil: the selected one).
    func botDeleteKey(botID: String, machine: String?) -> AidenBotDeleteQueue.Key {
        AidenBotDeleteQueue.Key(instanceId: botDeleteInstanceId(machine: machine), botID: botID)
    }

    /// Deletes a Bot for a page that closes at once (a Profile, a Bot chat).
    /// The app-wide alert says so if the Mac refuses, since the page that
    /// asked is gone; a message already showing (a revoked pairing) stays.
    /// `queue` is the shared one unless a test passes its own.
    func deleteBotInBackground(
        botID: String,
        name: String,
        machine: String?,
        queue: AidenBotDeleteQueue? = nil,
        operation: @escaping @MainActor () async throws -> Void,
        then completion: @escaping @MainActor (AidenBotDeleteQueue.Outcome) -> Void = { _ in }
    ) {
        (queue ?? .shared).deleteInBackground(
            botDeleteKey(botID: botID, machine: machine),
            name: name,
            operation: operation,
            report: { [weak self] message in
                guard let self, self.presentedError == nil else { return }
                self.presentedError = message
            },
            then: completion
        )
    }
}
