import Foundation
import Observation

/// The folders a computer lets this phone start from. They are the ones its
/// owner approved there, each named by a token the computer issued.
@MainActor
@Observable
final class AidenFolderRootsModel {
    struct Roots: Sendable {
        let context: AidenRemoteRequestContext
        let roots: [AidenBrowserRoot]
    }

    /// Nil until the computer has answered once.
    private(set) var loaded: Roots?
    private(set) var failure: String?
    @ObservationIgnored private var read = AidenReadPhase<Roots>()

    func load(coordinator: AidenRemoteCoordinator) async {
        let token = read.begin()
        failure = nil
        do {
            let context = try coordinator.requestContext()
            let roots = try await coordinator.browserRoots(context: context)
            if coordinator.isCurrent(context) {
                read.finish(token, Roots(context: context, roots: roots))
            } else {
                read.cancel(token)
            }
        } catch {
            if aidenIsCancellation(error) { read.cancel(token) } else { read.fail(token, error.localizedDescription) }
        }
        guard !read.isLoading else { return }
        loaded = read.value
        failure = read.failure
    }
}

/// One folder on the computer: what is in it, and adding it as a workspace.
@MainActor
@Observable
final class AidenFolderPageModel {
    private(set) var state: AidenFolderPageMachine.State = .unread
    /// Why the computer didn't add this folder. Reading it again is another matter.
    private(set) var addFailure: String?
    @ObservationIgnored private var machine = AidenFolderPageMachine()
    private let context: AidenRemoteRequestContext
    private let location: String

    init(context: AidenRemoteRequestContext, location: String) {
        self.context = context
        self.location = location
    }

    func load(coordinator: AidenRemoteCoordinator) async { await run(.load, coordinator: coordinator) }

    func loadMore(coordinator: AidenRemoteCoordinator) async { await run(.loadMore, coordinator: coordinator) }

    private func run(_ event: AidenFolderPageMachine.Event, coordinator: AidenRemoteCoordinator) async {
        for case .read(let id, let cursor) in send(event) {
            do {
                let page = try await coordinator.browserChildren(context: context, location: location, cursor: cursor)
                send(coordinator.isCurrent(context) ? .answered(id, page) : .cancelled(id))
            } catch {
                let isOver = aidenIsCancellation(error) || !coordinator.isCurrent(context)
                send(isOver ? .cancelled(id) : .failed(id, error.localizedDescription))
            }
        }
    }

    @discardableResult
    private func send(_ event: AidenFolderPageMachine.Event) -> [AidenFolderPageMachine.Effect] {
        let effects = machine.handle(event)
        if state != machine.state { state = machine.state }
        return effects
    }

    /// The workspace, once the computer has made one from this folder.
    func add(coordinator: AidenRemoteCoordinator) async -> AidenWorkspace? {
        addFailure = nil
        let outcome = await coordinator.createSelectedFolderWorkspaceOutcome(context: context, location: location, name: nil)
        if case .success(let workspace) = outcome { return workspace }
        if outcome.isDefinitiveFailure, coordinator.isCurrent(context) {
            addFailure = coordinator.presentedError
                ?? String(localized: "The selection may have expired. Open the folder again and retry.")
            // The page says it, so the shell's alert has nothing left to repeat.
            coordinator.presentedError = nil
        }
        return nil
    }
}
