import Foundation

/// One batch of files on its way to the Mac for the next message. Stop frees
/// the composer at once, so a new batch can start while the stopped one unwinds.
struct AidenBotAttachmentBatchMachine: Equatable, Sendable {
    typealias Token = Int

    enum State: Equatable, Sendable {
        case idle
        /// No progress until the first file is read and goes out.
        case attaching(Token, AidenUploadProgress?)
        case stopping(Token, AidenUploadProgress?)
    }

    enum Event: Equatable, Sendable {
        case started
        case uploading(Token, index: Int, count: Int)
        case progressed(Token, index: Int, fraction: Double)
        case stopped
        case ended(Token)
    }

    enum Effect: Equatable, Sendable {
        case attach(Token)
        case cancel
        /// The batch is over and no other has started: its cards go.
        case clearCards
    }

    private(set) var state: State = .idle
    private var lastToken: Token = 0

    var isAttaching: Bool {
        if case .attaching = state { return true }
        return false
    }

    var progress: AidenUploadProgress? {
        switch state {
        case .idle: nil
        case .attaching(_, let progress), .stopping(_, let progress): progress
        }
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (event, state) {
        case (.started, .idle), (.started, .stopping):
            lastToken += 1
            state = .attaching(lastToken, nil)
            return [.attach(lastToken)]

        case (.uploading(let token, let index, let count), .attaching(let current, _)):
            if token == current { state = .attaching(token, AidenUploadProgress(index: index, count: count, fraction: 0)) }
            return []
        case (.progressed(let token, let index, let fraction), .attaching(let current, let progress)):
            // A late report from an earlier upload or batch never moves the bar back.
            if token == current, let progress, progress.index == index, let next = progress.advanced(to: fraction) {
                state = .attaching(token, next)
            }
            return []

        case (.stopped, .attaching(let token, let progress)):
            state = .stopping(token, progress)
            return [.cancel]
        case (.stopped, .idle), (.stopped, .stopping):
            return []

        case (.ended(let token), .attaching(let current, _)), (.ended(let token), .stopping(let current, _)):
            guard token == current else { return [] }
            state = .idle
            return [.clearCards]
        case (.uploading, .idle), (.uploading, .stopping), (.progressed, .idle), (.progressed, .stopping), (.ended, .idle):
            return []

        case (.started, .attaching):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []
        }
    }
}
