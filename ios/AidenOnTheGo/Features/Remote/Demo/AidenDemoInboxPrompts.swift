#if DEBUG
    import Foundation

    /// Figma 07's Inbox cards. With `-AidenDemoInboxPrompts`, the run behind each
    /// chat that needs approval asks to run one command, the run behind each chat
    /// that needs input asks one quick question, and the Mac takes the phone's
    /// answer. The first chat from earlier on is marked Done.
    /// `-AidenDemoInboxPromptsFail` makes every answer fail a moment after it is
    /// sent, so the card puts its prompt back.
    enum AidenDemoInboxPrompts {
        static var isRequested: Bool {
            ProcessInfo.processInfo.arguments.contains("-AidenDemoInboxPrompts")
        }

        static var failsAnswers: Bool {
            ProcessInfo.processInfo.arguments.contains("-AidenDemoInboxPromptsFail")
        }

        static let command = "npm run test:remote"
        static let question = "Window or aisle for Sunday’s return flight?"
        static let replies = ["Window", "Aisle", "Either"]

        static func runId(chatId: String) -> String { "run_inbox_\(chatId)" }
        static func approvalId(chatId: String) -> String { "approval_inbox_\(chatId)" }
        static func promptId(chatId: String) -> String { "prompt_inbox_\(chatId)" }

        /// The grants a phone needs to read and answer a run it didn't start.
        static func grant(_ installation: inout AidenInstallation) {
            installation.deviceCapabilities += [.runsObserve, .runsControl]
            installation.serverCapabilities? += [.runsObserve, .runsControl]
            if !installation.serverFeatures.contains(AidenServer.phoneRunControlFeature) {
                installation.serverFeatures.append(AidenServer.phoneRunControlFeature)
            }
        }

        /// The rows with the first one from earlier on marked Done.
        static func markingDone(_ rows: [[String: Any]]) -> [[String: Any]] {
            var rows = rows
            if let index = rows.firstIndex(where: { $0["inboxBucket"] as? String == "earlier" }),
                let updated = rows[index]["updatedAt"]
            {
                rows[index]["doneAt"] = updated
                rows[index]["inboxBucket"] = "done"
            }
            return rows
        }

        static func register(instanceId: String, rows: [[String: Any]], responder: AidenDemoResponder) {
            let fails = failsAnswers
            for row in rows {
                guard let chatId = row["id"] as? String, let state = row["rowState"] as? String else { continue }
                let runId = runId(chatId: chatId)
                let current = "/chats/\(chatId)/runs/current/events"
                guard state == "needs_approval" || state == "needs_input" else { continue }
                // An opened chat follows the run past its prompt; it stays waiting.
                _ = responder.hold(instanceId: instanceId, path: "/runs/\(runId)/events")
                switch state {
                case "needs_approval":
                    let approvalId = approvalId(chatId: chatId)
                    responder.stream(instanceId: instanceId, path: current) {
                        runBody(
                            runId: runId, chatId: chatId,
                            prompt: ("approval_required", approvalPayload(approvalId: approvalId)))
                    }
                    let respond = "/runs/\(runId)/approvals/\(approvalId)/respond"
                    if fails {
                        responder.delay(instanceId: instanceId, path: respond) { 1.2 }
                        responder.reply(
                            instanceId: instanceId, method: "POST", path: respond, status: 500, json: failure())
                    } else {
                        responder.reply(instanceId: instanceId, method: "POST", path: respond, status: 200) { _, body in
                            approvalResult(runId: runId, approvalId: approvalId, request: body)
                        }
                    }
                case "needs_input":
                    let promptId = promptId(chatId: chatId)
                    responder.stream(instanceId: instanceId, path: current) {
                        runBody(
                            runId: runId, chatId: chatId,
                            prompt: ("question_required", questionPayload(promptId: promptId)))
                    }
                    let respond = "/runs/\(runId)/questions/\(promptId)/respond"
                    if fails {
                        responder.delay(instanceId: instanceId, path: respond) { 1.2 }
                        responder.reply(
                            instanceId: instanceId, method: "POST", path: respond, status: 500, json: failure())
                    } else {
                        responder.reply(
                            instanceId: instanceId,
                            method: "POST",
                            path: respond,
                            status: 200,
                            json: data([
                                "runId": runId, "promptId": promptId, "outcome": "answered",
                                "resolvedAt": timestamp(Date()),
                            ])
                        )
                    }
                default:
                    continue
                }
            }
        }

        // MARK: - Bodies

        static func approvalPayload(approvalId: String) -> [String: Any] {
            [
                "approvalId": approvalId, "summary": command, "toolCallId": "call_\(approvalId)",
                "toolName": "run_command", "canAllow": true, "scopes": ["once", "always"],
                "card": [
                    "kind": "mac", "mac": "shell", "title": "Run on your Mac?",
                    "arguments": [["key": "tool", "value": "Run command"]],
                    "body": ["format": "command", "text": command],
                    "explanation": "Run the remote test suite before merging?",
                    "buttons": [
                        ["label": "Deny", "decision": "deny", "answered": "Denied"],
                        ["label": "Allow once", "decision": "allow", "answered": "Allowed once"],
                        // The Mac's own wording; the card shortens it to "Always".
                        [
                            "label": "Allow in this workspace", "decision": "allow", "scope": "always",
                            "answered": "Always allowed in this workspace",
                        ],
                    ],
                ] as [String: Any],
            ]
        }

        static func questionPayload(promptId: String) -> [String: Any] {
            [
                "promptId": promptId, "toolCallId": "call_\(promptId)",
                "questions": [
                    [
                        "question": question, "header": "Seat", "multiSelect": false,
                        "options": [
                            ["label": "Window", "description": "A window seat"],
                            ["label": "Aisle", "description": "An aisle seat"],
                            ["label": "Either", "description": "Whichever is free"],
                        ],
                    ]
                ],
            ]
        }

        /// A run that started, is running and waits on its prompt. The stream
        /// stays open after it, as the Mac's does.
        private static func runBody(runId: String, chatId: String, prompt: (String, [String: Any])) -> Data {
            let now = Date()
            let events: [(String, [String: Any])] = [
                ("run.started", ["runId": runId, "chatId": chatId, "origin": "remote"]),
                ("status", ["state": "running"]),
                prompt,
            ]
            let frames = events.enumerated().map { index, event in
                let frame: [String: Any] = [
                    "protocolVersion": 1, "streamId": runId, "sequence": index + 1,
                    "timestamp": timestamp(now), "type": event.0, "terminal": false, "payload": event.1,
                ]
                return "id: \(index + 1)\nevent: \(event.0)\ndata: \(String(decoding: data(frame), as: UTF8.self))\n\n"
            }
            return Data(frames.joined().utf8)
        }

        private static func approvalResult(runId: String, approvalId: String, request: Data) -> Data {
            let body = (try? JSONSerialization.jsonObject(with: request)) as? [String: Any]
            var result: [String: Any] = [
                "runId": runId, "approvalId": approvalId,
                "decision": body?["decision"] as? String ?? "deny",
                "resolvedAt": timestamp(Date()),
            ]
            if let scope = body?["scope"] as? String { result["scope"] = scope }
            return data(result)
        }

        private static func failure() -> Data {
            data([
                "error": [
                    "code": "internal_error",
                    "message": "The Mac couldn’t take the answer.",
                    "requestId": "request_demo_inbox_prompt",
                    "retryable": false,
                ]
            ])
        }

        private static func timestamp(_ date: Date) -> String {
            let formatter = ISO8601DateFormatter()
            formatter.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
            return formatter.string(from: date)
        }

        private static func data(_ object: Any) -> Data {
            // Every value here is built above from literals, so serialization cannot fail.
            try! JSONSerialization.data(withJSONObject: object, options: [.sortedKeys])
        }
    }
#endif
