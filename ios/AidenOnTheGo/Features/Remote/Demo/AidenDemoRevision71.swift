#if DEBUG
import Foundation
import Synchronization

/// The `full` scenario's contract revision 71 answers, in the shapes of
/// `contract.json`'s `phoneDirection` samples: spend by Bot, keep-awake and
/// each workspace's saved pages. A page's document isn't served here: the
/// responder answers JSON only, so the viewer route stays a demo 404 until a
/// screen needs it.
enum AidenDemoRevision71 {
    /// The workspaces that keep pages; the others list none.
    static let pagesByWorkspace: [String: [(id: String, title: String, hoursAgo: Double)]] = [
        AidenDemoFull.gitWorkspaceId: [
            ("artifact_release_checklist", "Release checklist", 2),
            ("artifact_weekly_metrics", "Weekly metrics", 26),
            ("artifact_crash_triage", "Crash triage board for the 0.30 release, by area and owner", 74),
        ],
        "workspace_notes": [
            ("artifact_reading_list", "Reading list", 50),
        ],
    ]

    static func register(instanceId id: String, host: AidenDemoFull.Host, responder: AidenDemoResponder, now: Date) {
        responder.reply(instanceId: id, path: "/spending/bots", status: 200, json: botSpending(host: host, now: now))

        let keepAwake = KeepAwake(enabled: host.triages)
        responder.reply(instanceId: id, path: "/server/keep-awake", status: 200) { _ in
            data(keepAwake.status())
        }
        responder.reply(instanceId: id, method: "PATCH", path: "/server/keep-awake", status: 200) { _, body in
            let enabled = (try? JSONSerialization.jsonObject(with: body) as? [String: Any])?["enabled"] as? Bool
            return data(keepAwake.set(enabled: enabled))
        }

        let workspaceIds = ["workspace_app", "workspace_notes", AidenDemoFull.archivedWorkspaceId, AidenDemoFull.worktreeWorkspaceId]
        for workspaceId in workspaceIds {
            let pages = (pagesByWorkspace[workspaceId] ?? []).map { page in
                [
                    "id": page.id, "title": page.title, "kind": "page",
                    "updatedAt": timestamp(now.addingTimeInterval(-page.hoursAgo * 3_600)),
                ]
            }
            responder.reply(instanceId: id, path: "/workspaces/\(workspaceId)/artifacts", status: 200, json: data(["artifacts": pages]))
        }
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
    private static func botSpending(host: AidenDemoFull.Host, now: Date) -> Data {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = .current
        let start = calendar.dateInterval(of: .month, for: now)?.start ?? now
        let end = calendar.date(byAdding: .month, value: 1, to: start) ?? now.addingTimeInterval(30 * 86_400)
        func row(_ botId: String, spent: Double, limit: Double?) -> [String: Any] {
            [
                "botId": botId, "spentUsd": spent,
                "periodStart": timestamp(start), "periodEnd": timestamp(end),
                "limitUsd": limit.map { $0 as Any } ?? NSNull(),
            ]
        }
        let totals = AidenDemoFull.usage(range: "month", now: now, scale: host.scale)["totals"] as? [String: Any]
        let monthCost = totals?["hostedCostUsd"] as? Double ?? 0
        func cents(_ value: Double) -> Double { (value * 100).rounded(.down) / 100 }
        let running = cents(monthCost * 0.6)
        return data([
            "periodStart": timestamp(start),
            "bots": [
                row(host.botId, spent: running, limit: max(1, (running / 0.8).rounded(.up))),
                row(AidenDemoFull.scoutBotId, spent: cents(monthCost * 0.25), limit: nil),
            ],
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
            ["revision": "keep_awake_revision_\(state.revision)", "supported": true, "enabled": state.enabled, "active": state.enabled]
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
#endif
