import Foundation
import Observation

/// The computer's speech model routes.
protocol AidenSpeechModelsTransport: Sendable {
    func speechStatus() async throws -> AidenSpeechStatus
    func downloadSpeechModel(_ id: String) async throws -> AidenSpeechStatus
    func cancelSpeechModelDownload(_ id: String) async throws -> AidenSpeechStatus
    func selectSpeechModel(_ id: String) async throws -> AidenSpeechStatus
}

extension AidenRemoteClient: AidenSpeechModelsTransport {}

/// Settings → Computer speech model: the models on the computer, a download's
/// progress, and which one is used.
@MainActor
@Observable
final class AidenSpeechModelsModel {
    private(set) var status: AidenSpeechStatus?
    private(set) var failure: String?
    private(set) var isLoading = false
    /// The change on its way, so its button can say so.
    private(set) var change: AidenSpeechModelsMachine.Change?

    @ObservationIgnored private var machine = AidenSpeechModelsMachine()
    @ObservationIgnored private let transport: @MainActor () throws -> any AidenSpeechModelsTransport
    @ObservationIgnored private let interval: Duration

    init(
        interval: Duration = .seconds(1),
        transport: @escaping @MainActor () throws -> any AidenSpeechModelsTransport
    ) {
        self.interval = interval
        self.transport = transport
    }

    convenience init(coordinator: AidenRemoteCoordinator) {
        self.init { try coordinator.remoteClient(for: coordinator.requestContext()) }
    }

    var downloads: [String] {
        status?.models.filter { $0.download?.status == "downloading" }.map(\.id) ?? []
    }

    /// What the page follows: each download and how far it is.
    var progress: String {
        status?.models.compactMap { model in
            model.download?.status == "downloading" ? "\(model.id):\(model.download?.percentage ?? 0)" : nil
        }.joined(separator: ",") ?? ""
    }

    func load() async { await send(.load) }

    func apply(_ change: AidenSpeechModelsMachine.Change) async { await send(.change(change)) }

    /// Reads again while a model downloads. The page runs it for as long as
    /// it shows.
    func follow() async {
        var last = progress
        while !last.isEmpty {
            try? await Task.sleep(for: interval)
            guard !Task.isCancelled else { return }
            await load()
            guard progress != last else { return }
            last = progress
        }
    }

    private func send(_ event: AidenSpeechModelsMachine.Event) async {
        for case .send(let request) in handle(event) {
            do {
                handle(.answered(request.token, try await answer(to: request)))
            } catch {
                handle(aidenIsCancellation(error) ? .cancelled(request.token) : .failed(request.token, error.localizedDescription))
            }
        }
    }

    private func answer(to request: AidenSpeechModelsMachine.Request) async throws -> AidenSpeechStatus {
        let client = try transport()
        return switch request {
        case .read: try await client.speechStatus()
        case .change(_, .download(let id)): try await client.downloadSpeechModel(id)
        case .change(_, .cancelDownload(let id)): try await client.cancelSpeechModelDownload(id)
        case .change(_, .select(let id)): try await client.selectSpeechModel(id)
        }
    }

    @discardableResult
    private func handle(_ event: AidenSpeechModelsMachine.Event) -> [AidenSpeechModelsMachine.Effect] {
        let effects = machine.handle(event)
        if status != machine.status { status = machine.status }
        if failure != machine.failure { failure = machine.failure }
        if change != machine.change { change = machine.change }
        let reading = machine.request != nil && machine.change == nil
        if isLoading != reading { isLoading = reading }
        return effects
    }
}
