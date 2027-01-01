import Foundation
import Observation

/// One value read from whichever computer is selected, for a row or a page of
/// Settings. Another computer starts from nothing, and the same one is read
/// again over what it last said.
struct AidenComputerReading<Value: Equatable & Sendable>: Equatable, Sendable {
    private(set) var computer: String?
    private(set) var phase = AidenReadPhase<Value>()

    mutating func begin(for computer: String?) -> UUID {
        if computer != self.computer {
            self.computer = computer
            phase.clear()
        }
        return phase.begin()
    }

    mutating func finish(_ token: UUID, _ value: Value) { phase.finish(token, value) }
    mutating func fail(_ token: UUID, _ message: String) { phase.fail(token, message) }
    mutating func cancel(_ token: UUID) { phase.cancel(token) }
}

/// The reading, with what its row or page shows.
@MainActor
@Observable
final class AidenComputerReadingModel<Value: Equatable & Sendable> {
    /// Nil until the computer has answered. What it last said stays through a
    /// reload and a failure.
    private(set) var value: Value?
    /// Why the last read failed. It stands while the computer is asked again.
    private(set) var failure: String?
    private(set) var isLoading = false
    @ObservationIgnored private var reading = AidenComputerReading<Value>()

    static var notConnected: String { String(localized: "Connect to your paired computer.") }

    /// `read` is nil when the computer can't be asked. It throws a
    /// cancellation when its answer no longer belongs to the selected one.
    func load(from source: String?, _ read: (@MainActor () async throws -> Value)?) async {
        let token = reading.begin(for: source)
        publish()
        if let read {
            do {
                reading.finish(token, try await read())
            } catch {
                if aidenIsCancellation(error) { reading.cancel(token) } else { reading.fail(token, error.localizedDescription) }
            }
        } else {
            reading.fail(token, Self.notConnected)
        }
        publish()
    }

    private func publish() {
        if value != reading.phase.value { value = reading.phase.value }
        if failure != reading.phase.failure { failure = reading.phase.failure }
        if isLoading != reading.phase.isLoading { isLoading = reading.phase.isLoading }
    }
}

extension AidenRemoteCoordinator {
    /// Reads from the selected computer, or nil when it can't be asked. The
    /// answer counts only while that computer is still the one selected.
    func reader<Value: Sendable>(
        _ read: @escaping @MainActor (AidenRemoteClient) async throws -> Value
    ) -> (@MainActor () async throws -> Value)? {
        guard let context = try? requestContext() else { return nil }
        return { [self] in
            do {
                let value = try await read(remoteClient(for: context))
                guard isCurrent(context) else { throw CancellationError() }
                return value
            } catch {
                throw isCurrent(context) ? error : CancellationError()
            }
        }
    }
}
