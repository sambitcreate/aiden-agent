import XCTest
@testable import AidenOnTheGo

/// A computer's workspace pages. The list can be held, replaced or fail;
/// documents answer from `documents` or fail with `documentFailure`.
private actor FakeArtifactsComputer: AidenWorkspaceArtifactsTransport {
    private var listJSON: String
    private var listFailure: Error?
    private var documentFailure: Error?
    private var holdsLists = false
    private var held: [CheckedContinuation<Void, Never>] = []
    private(set) var documentRequests: [(artifactId: String, scheme: String, theme: String)] = []
    var documents: [String: String] = [:]

    init(listJSON: String) {
        self.listJSON = listJSON
    }

    func configure(
        listJSON: String? = nil, listFailure: Error? = nil, documentFailure: Error? = nil, holdsLists: Bool = false
    ) {
        if let listJSON { self.listJSON = listJSON }
        self.listFailure = listFailure
        self.documentFailure = documentFailure
        self.holdsLists = holdsLists
    }

    func setDocument(_ html: String, for id: String) { documents[id] = html }

    var heldCount: Int { held.count }

    func release() {
        holdsLists = false
        let waiting = held
        held = []
        waiting.forEach { $0.resume() }
    }

    func workspaceArtifacts(workspaceId: String) async throws -> AidenWorkspaceArtifactList {
        let json = listJSON
        if holdsLists {
            await withCheckedContinuation { held.append($0) }
        }
        if let listFailure { throw listFailure }
        return try AidenRemoteJSONDecoder.decode(AidenWorkspaceArtifactList.self, from: Data(json.utf8))
    }

    func workspaceArtifactDocument(workspaceId: String, artifactId: String, scheme: String, theme: String) async throws
        -> String
    {
        documentRequests.append((artifactId, scheme, theme))
        if let documentFailure { throw documentFailure }
        return documents[artifactId] ?? "<p>\(artifactId)</p>"
    }
}

@MainActor
final class AidenWorkspaceArtifactsModelTests: XCTestCase {
    private static func list(_ pages: [(id: String, title: String, updatedAt: String)], truncated: Bool? = nil)
        -> String
    {
        let rows = pages.map {
            #"{"id":"\#($0.id)","title":"\#($0.title)","kind":"page","updatedAt":"\#($0.updatedAt)"}"#
        }
        let tail = truncated.map { #","truncated":\#($0)"# } ?? ""
        return #"{"artifacts":[\#(rows.joined(separator: ","))]\#(tail)}"#
    }

    private static let twoPages = list([
        ("artifact_old", "Old notes", "2026-11-20T09:00:00.000Z"),
        ("artifact_new", "Release checklist", "2026-11-28T09:00:00.000Z"),
    ])

    private static func serverError(_ status: Int, code: String) throws -> AidenRemoteClientError {
        let json = #"{"code":"\#(code)","message":"refused","requestId":"req_test_1","retryable":false}"#
        return .server(
            statusCode: status,
            body: try AidenRemoteJSONDecoder.decode(AidenRemoteErrorEnvelope.Body.self, from: Data(json.utf8))
        )
    }

    private static let light = AidenVisualViewerAppearance(scheme: .light, theme: .aiden)
    private static let dark = AidenVisualViewerAppearance(scheme: .dark, theme: .aiden)

    func testOnlyARevision71DesktopIsAsked() {
        let mac = AidenServerHost(platform: .darwin, kind: .desktop)
        let server = AidenServerHost(platform: .linux, kind: .server)
        typealias Model = AidenWorkspaceArtifactsModel

        XCTAssertEqual(Model.route(host: mac, isOnline: true, canReadWorkspaces: true), .ask)
        XCTAssertEqual(
            Model.route(
                host: AidenServerHost(platform: .linux, kind: .desktop), isOnline: true, canReadWorkspaces: true), .ask)
        XCTAssertEqual(Model.route(host: mac, isOnline: false, canReadWorkspaces: true), .offline)
        XCTAssertEqual(
            Model.route(host: nil, isOnline: true, canReadWorkspaces: true), .unavailable(Model.needsNewerAiden))
        XCTAssertEqual(
            Model.route(host: server, isOnline: true, canReadWorkspaces: true), .unavailable(Model.notOnThisComputer))
        XCTAssertEqual(Model.route(host: mac, isOnline: true, canReadWorkspaces: false), .unavailable(Model.noAccess))
    }

    func testTheListShowsNewestFirst() async {
        let computer = FakeArtifactsComputer(listJSON: Self.twoPages)
        let model = AidenWorkspaceArtifactsModel(workspaceId: "workspace_app")
        XCTAssertEqual(model.phase, .loading)

        await model.load(route: .ask, transport: computer)

        XCTAssertEqual(model.phase, .loaded)
        XCTAssertEqual(model.artifacts.map(\.title), ["Release checklist", "Old notes"])
        XCTAssertFalse(model.truncated)
    }

    func testALongListSaysOnlyTheNewestShow() async {
        let computer = FakeArtifactsComputer(
            listJSON: Self.list([("artifact_a", "A", "2026-11-28T09:00:00.000Z")], truncated: true))
        let model = AidenWorkspaceArtifactsModel(workspaceId: "workspace_app")
        await model.load(route: .ask, transport: computer)

        XCTAssertTrue(model.truncated)
    }

    /// `aiden serve`, or a desktop without the viewer, answers 404.
    func testAMissingRouteSaysTheComputerKeepsNoPages() async throws {
        let computer = FakeArtifactsComputer(listJSON: Self.twoPages)
        await computer.configure(listFailure: try Self.serverError(404, code: "not_found"))
        let model = AidenWorkspaceArtifactsModel(workspaceId: "workspace_app")

        await model.load(route: .ask, transport: computer)

        XCTAssertEqual(model.phase, .unavailable(AidenWorkspaceArtifactsModel.notOnThisComputer))
        XCTAssertTrue(model.artifacts.isEmpty)
    }

    func testAFirstReadThatFailsSaysWhy() async {
        let computer = FakeArtifactsComputer(listJSON: Self.twoPages)
        await computer.configure(listFailure: URLError(.notConnectedToInternet))
        let model = AidenWorkspaceArtifactsModel(workspaceId: "workspace_app")

        await model.load(route: .ask, transport: computer)
        XCTAssertEqual(model.phase, .failed(AidenWorkspaceArtifactsModel.offline))

        await computer.configure(listFailure: AidenRemoteClientError.invalidResponse)
        await model.load(route: .ask, transport: computer)
        XCTAssertEqual(model.phase, .failed(AidenWorkspaceArtifactsModel.couldNotLoad))
    }

    /// A reconnect reads again behind skeletons, not under the stale failure.
    func testAReconnectLoadsBehindSkeletonsNotTheOldFailure() async {
        let computer = FakeArtifactsComputer(listJSON: Self.twoPages)
        let model = AidenWorkspaceArtifactsModel(workspaceId: "workspace_app")
        await model.load(route: .offline, transport: nil)
        XCTAssertEqual(model.phase, .failed(AidenWorkspaceArtifactsModel.offline))

        await computer.configure(holdsLists: true)
        let reconnect = Task { await model.load(route: .ask, transport: computer) }
        for _ in 0..<200 where await computer.heldCount == 0 { await Task.yield() }
        XCTAssertEqual(model.phase, .loading)

        await computer.release()
        await reconnect.value
        XCTAssertEqual(model.phase, .loaded)
        XCTAssertEqual(model.artifacts.count, 2)
    }

    func testAFailedRefreshKeepsTheListOnScreen() async {
        let computer = FakeArtifactsComputer(listJSON: Self.twoPages)
        let model = AidenWorkspaceArtifactsModel(workspaceId: "workspace_app")
        await model.load(route: .ask, transport: computer)

        await computer.configure(listFailure: URLError(.timedOut))
        await model.load(route: .ask, transport: computer)

        XCTAssertEqual(model.phase, .loaded)
        XCTAssertEqual(model.artifacts.count, 2)
        XCTAssertEqual(model.refreshFailure, AidenWorkspaceArtifactsModel.offline)

        // The computer going offline keeps the list too.
        await computer.configure()
        await model.load(route: .ask, transport: computer)
        XCTAssertNil(model.refreshFailure)
        await model.load(route: .offline, transport: nil)
        XCTAssertEqual(model.artifacts.count, 2)
        XCTAssertEqual(model.refreshFailure, AidenWorkspaceArtifactsModel.offline)
    }

    func testAnOlderReadCantReplaceANewerOne() async {
        let computer = FakeArtifactsComputer(listJSON: Self.twoPages)
        await computer.configure(holdsLists: true)
        let model = AidenWorkspaceArtifactsModel(workspaceId: "workspace_app")
        let older = Task { await model.load(route: .ask, transport: computer) }
        for _ in 0..<200 where await computer.heldCount == 0 { await Task.yield() }

        let fresh = FakeArtifactsComputer(
            listJSON: Self.list([("artifact_fresh", "Fresh page", "2026-11-29T09:00:00.000Z")]))
        await model.load(route: .ask, transport: fresh)
        await computer.release()
        await older.value

        XCTAssertEqual(model.artifacts.map(\.title), ["Fresh page"])
    }

    func testAPageOpensDrawnForThePhonesLook() async {
        let computer = FakeArtifactsComputer(listJSON: Self.twoPages)
        await computer.setDocument("<h1>Checklist</h1>", for: "artifact_new")
        let model = AidenWorkspaceArtifactsModel(workspaceId: "workspace_app")
        await model.load(route: .ask, transport: computer)
        let page = model.artifacts[0]

        let load = await model.document(page, appearance: Self.dark, transport: computer)

        guard case .live(let html) = load else { return XCTFail("Expected the live page, got \(load)") }
        XCTAssertEqual(html, "<h1>Checklist</h1>")
        let requests = await computer.documentRequests
        XCTAssertEqual(requests.map(\.scheme), ["dark"])
        XCTAssertEqual(requests.map(\.theme), ["aiden"])
    }

    /// The computer dropping off shows the last copy, for the same look only.
    func testAnUnreachableComputerShowsTheLastCopy() async {
        let computer = FakeArtifactsComputer(listJSON: Self.twoPages)
        let model = AidenWorkspaceArtifactsModel(workspaceId: "workspace_app")
        await model.load(route: .ask, transport: computer)
        let page = model.artifacts[0]
        _ = await model.document(page, appearance: Self.light, transport: computer)

        await computer.configure(documentFailure: URLError(.networkConnectionLost))
        let again = await model.document(page, appearance: Self.light, transport: computer)
        let otherLook = await model.document(page, appearance: Self.dark, transport: computer)
        let offline = await model.document(page, appearance: Self.light, transport: nil)

        guard case .cached = again else { return XCTFail("Expected the cached page, got \(again)") }
        guard case .failed = otherLook else { return XCTFail("A different look has no copy, got \(otherLook)") }
        guard case .cached = offline else { return XCTFail("Expected the cached page offline, got \(offline)") }
    }

    /// A removed page is shown as gone, never as a stale copy.
    func testARemovedPageSaysSoInsteadOfShowingAnOldCopy() async throws {
        let computer = FakeArtifactsComputer(listJSON: Self.twoPages)
        let model = AidenWorkspaceArtifactsModel(workspaceId: "workspace_app")
        await model.load(route: .ask, transport: computer)
        let page = model.artifacts[0]
        _ = await model.document(page, appearance: Self.light, transport: computer)

        let missing = try Self.serverError(404, code: "not_found")
        await computer.configure(documentFailure: missing)
        let load = await model.document(page, appearance: Self.light, transport: computer)

        guard case .failed(let message) = load else { return XCTFail("Expected a failure, got \(load)") }
        XCTAssertEqual(message, AidenWorkspaceArtifactsModel.documentFailureMessage(for: missing))
        XCTAssertNotEqual(message, AidenWorkspaceArtifactsModel.documentFailureMessage(for: URLError(.timedOut)))
    }

    /// A workspace without a folder has no files or Git, but its saved pages
    /// are served by workspace, so Artifacts stays open from its page.
    func testAWorkspaceWithoutAFolderStillOpensItsArtifacts() {
        XCTAssertTrue(AidenWorkspaceTool.artifacts.isAvailable(hasFolder: false))
        XCTAssertFalse(AidenWorkspaceTool.files.isAvailable(hasFolder: false))
        XCTAssertFalse(AidenWorkspaceTool.git.isAvailable(hasFolder: false))
        XCTAssertTrue(AidenWorkspaceTool.files.isAvailable(hasFolder: true))
        XCTAssertTrue(AidenWorkspaceTool.git.isAvailable(hasFolder: true))
    }
}
