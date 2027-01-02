#if DEBUG
    import Foundation
    import Synchronization

    /// The `full` scenario's contract revision 71 answers, in the shapes of
    /// `contract.json`'s `phoneDirection` samples: spend by Bot, keep-awake and
    /// each workspace's saved pages, with each page's self-contained document
    /// drawn for the scheme the phone asks for.
    enum AidenDemoRevision71 {
        /// The workspaces that keep pages; the others list none.
        static let pagesByWorkspace: [String: [(id: String, title: String, hoursAgo: Double)]] = [
            AidenDemoFull.gitWorkspaceId: [
                ("artifact_release_checklist", "Release checklist", 2),
                ("artifact_weekly_metrics", "Weekly metrics", 26),
                ("artifact_crash_triage", "Crash triage board for the 0.30 release, by area and owner", 74),
            ],
            "workspace_notes": [
                ("artifact_reading_list", "Reading list", 50)
            ],
        ]

        static func register(instanceId id: String, host: AidenDemoFull.Host, responder: AidenDemoResponder, now: Date)
        {
            responder.reply(
                instanceId: id, path: "/spending/bots", status: 200, json: botSpending(host: host, now: now))

            let keepAwake = KeepAwake(enabled: host.triages)
            responder.reply(instanceId: id, path: "/server/keep-awake", status: 200) { _ in
                data(keepAwake.status())
            }
            responder.reply(instanceId: id, method: "PATCH", path: "/server/keep-awake", status: 200) { _, body in
                let enabled = (try? JSONSerialization.jsonObject(with: body) as? [String: Any])?["enabled"] as? Bool
                return data(keepAwake.set(enabled: enabled))
            }

            let workspaceIds = [
                "workspace_app", "workspace_notes", AidenDemoFull.archivedWorkspaceId,
                AidenDemoFull.worktreeWorkspaceId,
            ]
            for workspaceId in workspaceIds {
                let pages = (pagesByWorkspace[workspaceId] ?? []).map { page in
                    [
                        "id": page.id, "title": page.title, "kind": "page",
                        "updatedAt": timestamp(now.addingTimeInterval(-page.hoursAgo * 3_600)),
                    ]
                }
                responder.reply(
                    instanceId: id, path: "/workspaces/\(workspaceId)/artifacts", status: 200,
                    json: data(["artifacts": pages]))
                for page in pagesByWorkspace[workspaceId] ?? [] {
                    responder.replyHTML(
                        instanceId: id, path: "/workspaces/\(workspaceId)/artifacts/\(page.id)/document"
                    ) { url in
                        document(
                            title: page.title,
                            dark: URLComponents(url: url, resolvingAgainstBaseURL: false)?
                                .queryItems?.first { $0.name == "scheme" }?.value == "dark")
                    }
                }
            }
        }

        /// A saved page as the computer draws it for the phone: self-contained,
        /// inline styles only, nothing fetched.
        static func document(title: String, dark: Bool) -> String {
            let (background, text, muted, fill) =
                dark
                ? ("#1c1c1e", "#f2f2f7", "#98989f", "#2c2c2e")
                : ("#ffffff", "#1c1c1e", "#6c6c70", "#f2f2f7")
            let escaped =
                title
                .replacingOccurrences(of: "&", with: "&amp;")
                .replacingOccurrences(of: "<", with: "&lt;")
                .replacingOccurrences(of: ">", with: "&gt;")
            let items = ["Ship the build to testers", "Check the crash list", "Write the release notes"]
                .map { "<li>\($0)</li>" }
                .joined()
            return """
                <!doctype html><html><head><meta charset="utf-8">\
                <meta name="viewport" content="width=device-width,initial-scale=1">\
                <style>body{margin:0;padding:24px 20px;background:\(background);color:\(text);\
                font:17px/1.45 -apple-system,system-ui,sans-serif}h1{font-size:28px;line-height:1.15;margin:0 0 6px}\
                p{color:\(muted);margin:0 0 20px}ul{list-style:none;padding:0;margin:0}\
                li{background:\(fill);border-radius:14px;padding:14px 16px;margin:0 0 10px}</style></head>\
                <body><h1>\(escaped)</h1><p>Saved by Aiden in this workspace.</p><ul>\(items)</ul></body></html>
                """
        }

        /// When each Bot last worked, for `GET /bots` summaries: the running Bot
        /// moments ago, the other one this morning after a stopped turn.
        static func recency(botId: String, host: AidenDemoFull.Host, now: Date) -> [String: Any] {
            if botId == host.botId { return ["lastActiveAt": timestamp(now.addingTimeInterval(-120))] }
            return ["lastActiveAt": timestamp(now.addingTimeInterval(-3 * 3_600)), "lastTurnEnd": "stopped"]
        }

        /// This calendar month's spend, carved out of the same computer's hosted
        /// cost for the month so By Bot never adds up to more than the Usage
        /// hero: the running Bot spends most and sits near its limit, the other
        /// spends less without one.
        static func botSpending(host: AidenDemoFull.Host, now: Date) -> Data {
            var calendar = Calendar(identifier: .gregorian)
            calendar.timeZone = .current
            let start = calendar.dateInterval(of: .month, for: now)?.start ?? now
            let end = calendar.date(byAdding: .month, value: 1, to: start) ?? now.addingTimeInterval(30 * 86_400)
            func row(_ botId: String, spent: Double, limit: Double?) -> [String: Any]? {
                guard spent > 0 else { return nil }
                return [
                    "botId": botId, "spentUsd": spent,
                    "periodStart": timestamp(start), "periodEnd": timestamp(end),
                    "limitUsd": limit.map { $0 as Any } ?? NSNull(),
                ]
            }
            let totals = AidenDemoFull.usage(range: "month", now: now, scale: host.scale)["totals"] as? [String: Any]
            let monthCost = totals?["hostedCostUsd"] as? Double ?? 0
            // Floor to whole cents once the month has enough spend; on the first
            // day of a month, keep the sub-cent share so neither Bot rounds down
            // to zero (which `AidenBotSpendRow` rejects as invalid).
            func share(_ fraction: Double) -> Double {
                let raw = monthCost * fraction
                let wholeCents = (raw * 100).rounded(.down) / 100
                return wholeCents > 0 ? wholeCents : raw
            }
            let running = share(0.6)
            let scout = share(0.25)
            let bots = [
                row(host.botId, spent: running, limit: max(1, (running / 0.8).rounded(.up))),
                row(AidenDemoFull.scoutBotId, spent: scout, limit: nil),
            ].compactMap { $0 }
            return data([
                "periodStart": timestamp(start),
                "bots": bots,
            ])
        }

        /// The keep-awake switch, kept across the screen's reads like the Mac's.
        private final class KeepAwake: Sendable {
            private let state: Mutex<(revision: Int, enabled: Bool)>

            init(enabled: Bool) {
                state = Mutex((1, enabled))
            }

            func status() -> [String: Any] {
                state.withLock { Self.object($0) }
            }

            func set(enabled: Bool?) -> [String: Any] {
                state.withLock { state in
                    if let enabled, enabled != state.enabled {
                        state.enabled = enabled
                        state.revision += 1
                    }
                    return Self.object(state)
                }
            }

            private static func object(_ state: (revision: Int, enabled: Bool)) -> [String: Any] {
                // `active` only while it is on: nothing holds the computer awake otherwise.
                [
                    "revision": "keep_awake_revision_\(state.revision)", "supported": true, "enabled": state.enabled,
                    "active": state.enabled,
                ]
            }
        }

        private static func data(_ value: Any) -> Data {
            (try? JSONSerialization.data(withJSONObject: value, options: [.sortedKeys])) ?? Data("{}".utf8)
        }

        private static func timestamp(_ date: Date) -> String {
            let formatter = ISO8601DateFormatter()
            formatter.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
            return formatter.string(from: date)
        }
    }

    /// `-AidenDemoLiveVisual` with the `full` scenario: the Mac offers the visual
    /// viewer, and the first chat's reply carries a visual the phone draws live in
    /// its row. The page speaks the viewer's channel: it reports its height, then
    /// `ready`.
    enum AidenDemoLiveVisual {
        static let launchArgument = "-AidenDemoLiveVisual"
        static let visualId = "visual_demo_weekly"
        static let feature = "chat-visual-viewer-v1"

        static var isRequested: Bool {
            ProcessInfo.processInfo.arguments.contains(launchArgument)
        }

        /// The chat the demo opens at launch: the studio Mac's first chat.
        static let navigationRequest = AidenNavigationRequest(
            destination: .chat("chat_studio_1"), instanceId: "studio", workspaceId: nil, startsVoice: false
        )

        static func register(instanceId id: String, responder: AidenDemoResponder) {
            let chatId = "chat_\(id)_1"
            let now = Date()
            responder.reply(instanceId: id, path: "/chats/\(chatId)", status: 200, json: chat(chatId: chatId, now: now))
            responder.replyHTML(instanceId: id, path: "/chats/\(chatId)/visuals/\(visualId)/document") { url in
                document(
                    dark: URLComponents(url: url, resolvingAgainstBaseURL: false)?
                        .queryItems?.first { $0.name == "scheme" }?.value == "dark")
            }
        }

        private static func chat(chatId: String, now: Date) -> Data {
            let formatter = ISO8601DateFormatter()
            formatter.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
            let stamp = formatter.string(from: now)
            let object: [String: Any] = [
                "id": chatId,
                "workspaceId": "workspace_app",
                "title": "Fix the flaky upload test",
                "messages": [
                    [
                        "id": "message_live_user", "role": "user", "text": "How did the upload retries do this week?",
                        "createdAt": stamp,
                    ],
                    [
                        "id": "message_live_assistant", "role": "assistant", "createdAt": stamp,
                        "text": "Retries fell every day after Tuesday's fix. Tap a bar to ask about that day.",
                        "visuals": [
                            [
                                "id": visualId, "kind": "html", "title": "Upload retries this week",
                                "fallbackText": "Mon 42 · Tue 38 · Wed 17 · Thu 9 · Fri 4",
                            ]
                        ],
                    ],
                ],
                "createdAt": stamp,
                "updatedAt": stamp,
                "revision": "chat_revision_live_visual",
            ]
            return (try? JSONSerialization.data(withJSONObject: object, options: [.sortedKeys])) ?? Data("{}".utf8)
        }

        /// A small bar chart that reports its height like the viewer page.
        static func document(dark: Bool) -> String {
            let (background, text, muted, bar) =
                dark
                ? ("#1c1c1e", "#f2f2f7", "#98989f", "#7aa2ff")
                : ("#ffffff", "#1c1c1e", "#6c6c70", "#3d6df2")
            let values = [("Mon", 42), ("Tue", 38), ("Wed", 17), ("Thu", 9), ("Fri", 4)]
            let bars = values.enumerated().map { index, entry in
                let height = entry.1 * 3
                return """
                    <g transform="translate(\(index * 58 + 8),0)"><rect y="\(140 - height)" width="40" height="\(height)" rx="6" \
                    fill="\(bar)" onclick="ask('\(entry.0)')"/><text x="20" y="160" text-anchor="middle">\(entry.0)</text>\
                    <text x="20" y="\(132 - height)" text-anchor="middle" class="v">\(entry.1)</text></g>
                    """
            }.joined()
            return """
                <!doctype html><html><head><meta charset="utf-8">\
                <meta name="viewport" content="width=device-width,initial-scale=1">\
                <style>html,body{margin:0;background:\(background);color:\(text);font:15px/1.4 -apple-system,system-ui,sans-serif}\
                main{padding:16px}h2{font-size:17px;margin:0 0 4px}p{color:\(muted);margin:0 0 12px}\
                svg{width:100%;height:auto;display:block}text{fill:\(muted);font-size:12px}.v{fill:\(text);font-weight:600}</style></head>\
                <body><main id="m"><h2>Upload retries this week</h2><p>Retries per day after the Tuesday fix.</p>\
                <svg viewBox="0 -16 296 186">\(bars)</svg></main><script>
                const post = (m) => window.webkit && window.webkit.messageHandlers.aidenVisual.postMessage(m);
                function ask(day) { post({ type: "prompt", text: "Why did retries change on " + day + "?" }); }
                const report = () => post({ type: "resize", height: Math.ceil(document.getElementById("m").getBoundingClientRect().height) });
                new ResizeObserver(report).observe(document.getElementById("m"));
                report();
                setTimeout(() => post({ type: "ready" }), 400);
                </script></body></html>
                """
        }
    }
#endif
