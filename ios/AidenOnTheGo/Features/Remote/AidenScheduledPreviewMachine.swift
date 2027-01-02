import Foundation
import Observation

/// The next run times of the schedule being edited. Changing the schedule or
/// its timezone drops both the dates and a request for them.
struct AidenScheduledPreviewMachine: Equatable, Sendable {
    typealias Token = Int

    enum State: Equatable, Sendable {
        case none
        /// The dates it last had stay while it is asked again.
        case loading(Token, over: [Date])
        case shown([Date])
    }

    enum Event: Equatable, Sendable {
        case preview
        case drop
        case answered(Token, [Date])
        case failed(Token)
    }

    enum Effect: Equatable, Sendable {
        case read(Token)
        case cancel
    }

    private(set) var state: State = .none
    private var lastToken: Token = 0

    var dates: [Date] {
        switch state {
        case .none: []
        case .loading(_, let dates), .shown(let dates): dates
        }
    }

    var isLoading: Bool {
        if case .loading = state { return true }
        return false
    }

    func isCurrent(_ token: Token) -> Bool {
        if case .loading(token, _) = state { return true }
        return false
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (state, event) {
        case (.none, .preview), (.loading, .preview), (.shown, .preview):
            lastToken += 1
            state = .loading(lastToken, over: dates)
            return [.read(lastToken)]
        case (.none, .drop):
            return []
        case (.loading, .drop), (.shown, .drop):
            let effects: [Effect] = isLoading ? [.cancel] : []
            state = .none
            return effects
        case (.loading(let current, _), .answered(let token, let dates)):
            if token == current { state = .shown(dates) }
            return []
        case (.loading(let current, let last), .failed(let token)):
            if token == current { state = last.isEmpty ? .none : .shown(last) }
            return []
        case (.none, .answered), (.none, .failed), (.shown, .answered), (.shown, .failed):
            return []
        }
    }
}

@MainActor
@Observable
final class AidenScheduledPreviewModel {
    private(set) var dates: [Date] = []
    private(set) var isLoading = false
    @ObservationIgnored private var machine = AidenScheduledPreviewMachine()
    @ObservationIgnored private var task = AidenTaskSlot<AidenScheduledPreviewMachine.Token>()

    /// `failed` is told why, unless the schedule has changed since.
    func preview(
        _ read: @escaping @MainActor () async throws -> [Date],
        failed: @escaping @MainActor (String) -> Void
    ) {
        for case .read(let token) in send(.preview) {
            task.start(token) {
                do {
                    self.send(.answered(token, try await read()))
                } catch {
                    let says = self.machine.isCurrent(token) && !aidenIsCancellation(error)
                    self.send(.failed(token))
                    if says { failed(error.localizedDescription) }
                }
                self.task.finish(token)
            }
        }
    }

    func drop() {
        if send(.drop).contains(.cancel) { task.cancel() }
    }

    @discardableResult
    private func send(_ event: AidenScheduledPreviewMachine.Event) -> [AidenScheduledPreviewMachine.Effect] {
        let effects = machine.handle(event)
        if dates != machine.dates { dates = machine.dates }
        if isLoading != machine.isLoading { isLoading = machine.isLoading }
        return effects
    }
}
