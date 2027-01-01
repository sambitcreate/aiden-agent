#if DEBUG
import Foundation
import Synchronization

/// The `full` scenario's folders: the Git workspace's tree with files that
/// open and save, and the approved folders Add workspace browses. Every handle
/// is opaque and shaped as the computer's are.
enum AidenDemoWorkspaceFiles {
    private static let folders = ["docs", "Sources", "Sources/Upload", "Tests"]

    private static let files: [String: String] = [
        "Package.swift": """
        // swift-tools-version: 6.0
        import PackageDescription

        let package = Package(
            name: "Upload",
            targets: [.target(name: "Upload"), .testTarget(name: "UploadTests", dependencies: ["Upload"])]
        )
        """,
        "README.md": "# Upload\n\nSends a file in chunks and tries a timed-out chunk again.\n",
        "docs/release-notes.md": "# Release notes\n\n- A chunk that times out is sent again, up to three times.\n",
        "Sources/Upload/RetryPolicy.swift": "struct RetryPolicy {\n    let limit = 3\n}\n",
        "Sources/Upload/Uploader.swift": """
        import Foundation

        struct Uploader {
            let queue: UploadQueue
            let limit = 3

            func upload(_ file: File) async throws {
                for chunk in file.chunks {
                    var tries = 0
                    while tries < limit {
                        do {
                            try await queue.send(chunk)
                            break
                        } catch is TimeoutError {
                            tries += 1
                        }
                    }
                    if tries == limit {
                        throw UploadError.timedOut
                    }
                }
            }

            func cancel() {
                queue.removeAll()
            }
        }
        """,
        "Sources/Upload/UploadQueue.swift": "actor UploadQueue {\n    func send(_ chunk: Chunk) async throws {}\n    func removeAll() {}\n}\n",
        "Tests/UploaderTests.swift": "import XCTest\n\nfinal class UploaderTests: XCTestCase {}\n",
    ]

    /// An approved folder and what is in it, by location.
    private static let approved: [String: (label: String, folders: [String])] = [
        "Client work": ("Client work", ["Harbour site", "Kiosk"]),
        "Documents": ("Documents", ["Invoices", "Travel"]),
        "Projects": ("Projects", ["Aiden", "Recipes", "Weather"]),
    ]

    static func register(instanceId id: String, responder: AidenDemoResponder) {
        let root = "/workspaces/\(AidenDemoFull.gitWorkspaceId)/files"
        responder.reply(instanceId: id, path: root, status: 200) { url in
            page(of: query("directory", in: url).flatMap { handle in folders.first { self.handle($0) == handle } } ?? "")
        }
        for (path, content) in files {
            let saved = Document(
                path: path, content: content,
                changesOnce: ProcessInfo.processInfo.arguments.contains("-AidenDemoFileChanges")
            )
            let route = "\(root)/\(handle(path))"
            responder.reply(instanceId: id, path: route, status: 200) { _ in saved.read() }
            responder.reply(instanceId: id, method: "PUT", path: route) { _, body in saved.write(body) }
        }

        responder.reply(instanceId: id, path: "/workspace-browser/roots", status: 200, json: data([
            "roots": approved.keys.sorted().map { name in
                ["id": "root_\(name.count)", "label": name, "location": location(name), "policyRevision": "policy_1"]
            },
        ]))
        responder.reply(instanceId: id, path: "/workspace-browser/children", status: 200) { url in
            let asked = query("location", in: url)
            let name = approved.keys.first { location($0) == asked }
            return data([
                "rootId": "root_1", "label": name ?? "Folder", "breadcrumbs": [[String: Any]](),
                "entries": (name.flatMap { approved[$0]?.folders } ?? []).map { folder in
                    ["id": "entry_\(folder.count)_\(folder.first!)", "name": folder, "location": location("\(name ?? "")_\(folder)")]
                },
                "nextCursor": NSNull(),
            ])
        }
    }

    /// One file, and what the phone last saved in it.
    private final class Document: Sendable {
        private let path: String
        private let state: Mutex<(content: String, version: Int)>
        /// The next save finds that someone wrote in the file on the computer.
        private let changesOnce: Mutex<Bool>

        init(path: String, content: String, changesOnce: Bool) {
            self.path = path
            state = Mutex((content, 1))
            self.changesOnce = Mutex(changesOnce)
        }

        func read() -> Data { state.withLock { answer($0) } }

        func write(_ body: Data?) -> (Int, Data) {
            if changesOnce.withLock({ changes in defer { changes = false }; return changes }) {
                state.withLock { $0 = ("// Written on the computer\n" + $0.content, $0.version + 1) }
                return (409, data(["error": [
                    "code": "revision_conflict", "message": "The file changed.", "requestId": "request_demo_file", "retryable": false,
                ]]))
            }
            let content = body.flatMap { try? JSONSerialization.jsonObject(with: $0) as? [String: Any] }?["content"] as? String
            return state.withLock {
                $0 = (content ?? $0.content, $0.version + 1)
                return (200, answer($0))
            }
        }

        private func answer(_ state: (content: String, version: Int)) -> Data {
            data([
                "id": handle(path), "displayPath": path, "content": state.content,
                "version": "version_\(state.version)", "truncated": false, "warning": NSNull(),
            ])
        }
    }

    private static func page(of directory: String) -> Data {
        func isInside(_ path: String) -> Bool { (path as NSString).deletingLastPathComponent == directory }
        func entry(_ path: String, kind: String, size: Int?) -> [String: Any] {
            [
                "id": handle(path), "displayPath": path, "name": (path as NSString).lastPathComponent,
                "kind": kind, "size": size ?? NSNull(), "language": NSNull(),
            ]
        }
        let entries = folders.filter(isInside).map { entry($0, kind: "directory", size: nil) }
            + files.keys.filter(isInside).sorted().map { entry($0, kind: "file", size: files[$0]?.utf8.count) }
        return data([
            "snapshotId": "files_demo_01", "entries": entries, "truncated": false,
            "maxEntries": 4_000, "maxDepth": 20, "directoryPath": directory, "nextCursor": NSNull(),
        ])
    }

    private static func handle(_ path: String) -> String {
        "file_" + String((slug(path) + String(repeating: "0", count: 43)).prefix(43))
    }

    private static func location(_ name: String) -> String { "location_\(slug(name))" }

    private static func slug(_ value: String) -> String {
        String(value.map { $0.isASCII && ($0.isLetter || $0.isNumber) ? $0 : "-" })
    }

    private static func query(_ name: String, in url: URL) -> String? {
        URLComponents(url: url, resolvingAgainstBaseURL: false)?.queryItems?.first { $0.name == name }?.value
    }

    private static func data(_ object: [String: Any]) -> Data {
        (try? JSONSerialization.data(withJSONObject: object)) ?? Data()
    }
}
#endif
