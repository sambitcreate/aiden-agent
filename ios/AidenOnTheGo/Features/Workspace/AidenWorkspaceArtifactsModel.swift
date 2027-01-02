import Foundation
import Observation

/// A workspace's pages on its computer (contract revision 71).
protocol AidenWorkspaceArtifactsTransport: Sendable {
    func workspaceArtifacts(workspaceId: String) async throws -> AidenWorkspaceArtifactList
    func workspaceArtifactDocument(
        workspaceId: String,
        artifactId: String,
        scheme: String,
        theme: String
    ) async throws -> String
}

extension AidenRemoteClient: AidenWorkspaceArtifactsTransport {}

/// The Artifacts page a workspace's tile opens (concept 16): the pages Aiden
/// saved in the workspace, newest first, each opening as a read-only snapshot
/// in the sandboxed viewer chat visuals use.
@MainActor
@Observable
final class AidenWorkspaceArtifactsModel {
    enum Phase: Equatable {
        /// Nothing read yet: skeleton rows.
        case loading
        /// The list, which may be empty.
        case loaded
        /// This computer keeps no pages to show; the text says why.
        case unavailable(String)
        /// The read failed and nothing is on screen; the text says why.
        case failed(String)
    }

    /// Whether the computer can be asked, worked out before any request.
    enum Route: Equatable {
        case ask
        case unavailable(String)
        case offline
    }

    let workspaceId: String
    private(set) var phase: Phase = .loading
    private(set) var artifacts: [AidenWorkspaceArtifactSummary] = []
    /// The workspace holds more pages than the computer listed.
    private(set) var truncated = false
    /// A refresh failed while the last list stays on screen.
    private(set) var refreshFailure: String?

    /// Bumped by each read, so an older read's answer can't replace a newer one.
    @ObservationIgnored private var loadGeneration = 0
    /// The last page drawn for each artifact and appearance, shown when the
    /// computer can't be reached. Memory only, and only for this page.
    @ObservationIgnored private var lastDocuments: [String: String] = [:]

    static let notOnThisComputer = String(
        localized:
            "This computer keeps no pages. Pages appear here for workspaces on a Mac or Linux desktop running Aiden.")
    static let needsNewerAiden = String(localized: "Update Aiden on this computer to see this workspace's pages here.")
    static let noAccess = String(localized: "This phone can't read this workspace's pages. Pair it again to allow it.")
    static let offline = String(localized: "Connect to this computer to see this workspace's pages.")
    static let couldNotLoad = String(localized: "Couldn't load this workspace's pages. Pull to try again.")

    init(workspaceId: String) {
        self.workspaceId = workspaceId
    }

    /// Whether to ask `host` for pages. A host older than revision 71 says
    /// nothing about itself and has no route; `aiden serve` keeps none.
    static func route(host: AidenServerHost?, isOnline: Bool, canReadWorkspaces: Bool) -> Route {
        guard isOnline else { return .offline }
        guard let host else { return .unavailable(needsNewerAiden) }
        if host.isHeadlessServer { return .unavailable(notOnThisComputer) }
        guard canReadWorkspaces else { return .unavailable(noAccess) }
        return .ask
    }

    /// Reads the list. Nil transport means `route` said not to ask.
    func load(route: Route, transport: (any AidenWorkspaceArtifactsTransport)?) async {
        loadGeneration += 1
        let generation = loadGeneration
        switch route {
        case .unavailable(let reason):
            settleUnavailable(reason)
            return
        case .offline:
            settleFailure(Self.offline)
            return
        case .ask:
            break
        }
        guard let transport else {
            settleFailure(Self.offline)
            return
        }
        // With no list on screen, a read shows skeletons, even over an
        // earlier failure that a reconnect has made stale.
        if phase != .loaded { phase = .loading }
        do {
            let list = try await transport.workspaceArtifacts(workspaceId: workspaceId)
            guard generation == loadGeneration else { return }
            artifacts = list.artifacts.sorted { $0.updatedAt > $1.updatedAt }
            truncated = list.truncated
            refreshFailure = nil
            phase = .loaded
        } catch {
            guard generation == loadGeneration, !(error is CancellationError), !Task.isCancelled else { return }
            if Self.isMissing(error) {
                settleUnavailable(Self.notOnThisComputer)
            } else if error is URLError {
                settleFailure(Self.offline)
            } else {
                settleFailure(Self.couldNotLoad)
            }
        }
    }

    /// One page for the viewer, drawn for the phone's look.
    func document(
        _ artifact: AidenWorkspaceArtifactSummary,
        appearance: AidenVisualViewerAppearance,
        transport: (any AidenWorkspaceArtifactsTransport)?
    ) async -> AidenVisualDocumentLoad {
        let key = "\(artifact.id)|\(appearance.scheme.rawValue)|\(appearance.theme.rawValue)"
        guard let transport else {
            if let cached = lastDocuments[key] { return .cached(cached) }
            return .failed(Self.offline)
        }
        do {
            let html = try await transport.workspaceArtifactDocument(
                workspaceId: workspaceId,
                artifactId: artifact.id,
                scheme: appearance.scheme.rawValue,
                theme: appearance.theme.rawValue
            )
            if lastDocuments.count >= 8 { lastDocuments.removeAll() }
            lastDocuments[key] = html
            return .live(html)
        } catch {
            if AidenVisualDocumentLoad.fallsBackToCache(after: error), let cached = lastDocuments[key] {
                return .cached(cached)
            }
            return .failed(Self.documentFailureMessage(for: error))
        }
    }

    static func documentFailureMessage(for error: Error) -> String {
        if error is URLError {
            return String(localized: "Can't reach your computer. Check the connection and try again.")
        }
        if isMissing(error) {
            return String(
                localized:
                    "This page can't be opened on the phone. It may have been removed, or this computer can't draw pages for the phone yet."
            )
        }
        switch error as? AidenRemoteClientError {
        case .missingCredential?, .installationChanged?:
            return String(localized: "This page can't be opened right now.")
        default:
            return String(localized: "Aiden Agent couldn't open this page.")
        }
    }

    private static func isMissing(_ error: Error) -> Bool {
        switch error as? AidenRemoteClientError {
        case .server(404, _)?, .unexpectedStatus(404)?: true
        default: false
        }
    }

    private func settleUnavailable(_ reason: String) {
        artifacts = []
        truncated = false
        refreshFailure = nil
        phase = .unavailable(reason)
    }

    /// A failed refresh keeps the list on screen and says so under it.
    private func settleFailure(_ reason: String) {
        if phase == .loaded {
            refreshFailure = reason
        } else {
            phase = .failed(reason)
        }
    }
}
