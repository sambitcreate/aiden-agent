#if DEBUG
    import Foundation

    /// The full and fleet demos' workspace run: one of the Studio Mac's workspace
    /// chats holds a settled coding run (reads, edits and commands, then the
    /// answer), so the transcript folds its work into one line and offers the
    /// run's changes. The access switch saves like a Mac, and a new chat's run
    /// keeps a task list, so the status line shows above the composer.
    enum AidenDemoWorkspaceRun {
        /// The "Draft release notes" chat in the Aiden Agent workspace.
        static let chatId = "chat_studio_5"

        static func register(instanceId id: String, row: [String: Any], responder: AidenDemoResponder) {
            guard id == "studio" else { return }
            responder.reply(instanceId: id, path: "/chats/\(chatId)", status: 200, json: chatJSON(row: row))
            for workspace in workspaces {
                responder.reply(instanceId: id, method: "PATCH", path: "/workspaces/\(workspace.id)", status: 200) {
                    _, body in
                    data(workspace.object(permission: permission(in: body)))
                }
            }
            responder.reply(instanceId: id, path: "/chats/\(newChatId)/tasks", status: 200, json: tasksJSON())
        }

        // MARK: The run

        private static let intro = "I'll start with the upload flow.\n\n"
        private static let middle =
            "The retry gave up after the first timeout. I'll loop three times and note the fix.\n\n"
        private static let answer =
            "Uploads now retry a timed-out chunk up to three times before failing, and the release notes describe the fix. `UploaderTests` passes."

        private static func chatJSON(row: [String: Any]) -> Data {
            let updated = row["updatedAt"] as? String ?? timestamp(Date())
            let created = row["createdAt"] as? String ?? updated
            let finishedAt = (ISO8601DateFormatter.demo.date(from: updated) ?? Date()).timeIntervalSince1970 * 1_000
            let startedAt = finishedAt - 134_000
            let first = intro.utf16.count
            let second = (intro + middle).utf16.count
            let calls: [(tool: String, target: String?, detail: String?, offset: Int, lines: (Int, Int)?)] = [
                ("read_file", "Sources/Upload/Uploader.swift", nil, first, nil),
                ("read_file", "Sources/Upload/UploadQueue.swift", nil, first, nil),
                ("read_file", "docs/release-notes.md", nil, first, nil),
                ("run_command", nil, "git log -5 --oneline", first, nil),
                ("edit_file", "Sources/Upload/Uploader.swift", nil, second, (12, 4)),
                ("write_file", "docs/release-notes.md", nil, second, (18, 0)),
                ("run_command", nil, "swift test --filter UploaderTests", second, nil),
            ]
            let span = 120_000.0 / Double(calls.count)
            let steps: [[String: Any]] = calls.enumerated().map { index, call in
                let start = startedAt + 4_000 + Double(index) * span
                var step: [String: Any] = [
                    "id": "tool-\(index + 1)", "order": index, "kind": "tool", "toolCallId": "call-\(index + 1)",
                    "toolName": call.tool, "label": call.tool, "status": "completed",
                    "startedAt": start, "updatedAt": start + span - 500, "finishedAt": start + span - 500,
                    "durationMs": span - 500, "contentOffset": call.offset,
                ]
                if let target = call.target { step["target"] = target }
                if let detail = call.detail { step["detail"] = detail }
                if let lines = call.lines { step["lineChanges"] = ["additions": lines.0, "deletions": lines.1] }
                return step
            }
            return data([
                "id": chatId,
                "workspaceId": row["workspaceId"] as Any,
                "title": row["title"] as Any,
                "messages": [
                    [
                        "id": "message_run_user", "role": "user", "createdAt": created,
                        "text":
                            "Draft release notes for the upload retry fix, and fix the retry while you're in there.",
                    ],
                    [
                        "id": "message_run_assistant", "role": "assistant", "createdAt": updated,
                        "text": intro + middle + answer,
                        "timeline": [
                            "version": 3, "generationId": "gen-run-1", "status": "completed",
                            "startedAt": startedAt, "finishedAt": finishedAt, "steps": steps,
                        ] as [String: Any],
                    ],
                ],
                "createdAt": created,
                "updatedAt": updated,
                "revision": "chat_revision_run",
            ])
        }

        // MARK: Access

        private struct Workspace {
            let id: String
            let name: String
            let revision: Int
            let git: [String: Any]?

            func object(permission: String) -> [String: Any] {
                let now = timestamp(Date())
                var object: [String: Any] = [
                    "id": id, "name": name, "permission": permission, "memoryEnabled": true,
                    "hasFolder": true, "isManagedWorktree": false,
                    "createdAt": now, "updatedAt": now, "revision": "workspace_revision_\(revision + 1)",
                ]
                if let git { object["git"] = git }
                return object
            }
        }

        private static let workspaces = [
            Workspace(
                id: "workspace_app", name: "Aiden Agent", revision: 7,
                git: ["isRepo": true, "branch": "feature/mobile", "uncommitted": 2]),
            Workspace(id: "workspace_notes", name: "Notes", revision: 1, git: nil),
        ]

        /// The permission a `PATCH /workspaces/{id}` body asks for.
        private static func permission(in body: Data) -> String {
            let object = (try? JSONSerialization.jsonObject(with: body)) as? [String: Any]
            return object?["permission"] as? String ?? "ask"
        }

        // MARK: A new chat's task list

        private static let newChatId = "chat_demo_new"

        private static func tasksJSON() -> Data {
            data([
                "version": 1, "chatId": newChatId, "availability": "ready", "epoch": "epoch-run",
                "revision": 1, "updatedAt": timestamp(Date()),
                "tasks": [
                    ["id": 1, "subject": "Read the upload flow", "status": "completed"],
                    [
                        "id": 2, "subject": "Retry a timed-out chunk", "status": "in_progress",
                        "activeForm": "Retrying a timed-out chunk",
                    ],
                    ["id": 3, "subject": "Run the uploader tests", "status": "pending"],
                ],
            ])
        }

        private static func data(_ value: Any) -> Data {
            (try? JSONSerialization.data(withJSONObject: value, options: [.sortedKeys])) ?? Data("{}".utf8)
        }

        private static func timestamp(_ date: Date) -> String {
            ISO8601DateFormatter.demo.string(from: date)
        }
    }

    extension ISO8601DateFormatter {
        /// Fractional seconds, as the demo rows write them.
        fileprivate static var demo: ISO8601DateFormatter {
            let formatter = ISO8601DateFormatter()
            formatter.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
            return formatter
        }
    }
#endif
