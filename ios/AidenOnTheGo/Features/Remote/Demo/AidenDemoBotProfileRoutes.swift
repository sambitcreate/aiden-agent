#if DEBUG
    import Foundation
    import Synchronization

    /// The Bot profile's answers on a `full` demo machine: what each Bot can use,
    /// routines whose switches stay where they were flipped, and, with
    /// `-AidenDemoBotPause`, a Mac that takes Pause and Resume and keeps a new
    /// name or subtitle for Scout. `-AidenDemoBotUX`
    /// serves its own catalog instead, so this stays out of its way.
    enum AidenDemoBotProfile {
        /// The Mac offers `bot:handoffs`, so the profile shows Pause.
        static var pauses: Bool {
            ProcessInfo.processInfo.arguments.contains("-AidenDemoBotPause")
        }

        /// `routines` are each Bot's standard routine objects; `scoutDetail` is
        /// Scout's standard detail, which Pause and Resume change.
        static func register(
            instanceId id: String,
            botIds: [String],
            scoutBotId: String,
            routines: [String: [[String: Any]]],
            scoutDetail: Data,
            responder: AidenDemoResponder
        ) {
            let catalog = data(catalog())
            responder.reply(instanceId: id, path: "/bot-capabilities", status: 200, json: catalog)
            let store = Store()
            for botId in botIds {
                responder.reply(
                    instanceId: id, path: "/bot-capabilities", query: "botId=\(botId)", status: 200, json: catalog)
                var list = routines[botId] ?? []
                if botId == scoutBotId { list.append(weeklyReview(botId: botId)) }
                // Whole objects as JSON, so the answers below capture only Sendable values.
                let stored = list.compactMap { routine -> (String, Data)? in
                    guard let routineId = routine["id"] as? String else { return nil }
                    return (routineId, data(routine))
                }
                responder.reply(instanceId: id, path: "/bots/\(botId)/routines", status: 200) { _ in
                    data(["routines": stored.map { store.routine($0.1, id: $0.0) }])
                }
                for (routineId, routine) in stored {
                    responder.reply(
                        instanceId: id, method: "PATCH", path: "/bots/\(botId)/routines/\(routineId)", status: 200
                    ) { _, body in
                        let change = (try? JSONSerialization.jsonObject(with: body)) as? [String: Any]
                        if let enabled = change?["enabled"] as? Bool { store.setEnabled(enabled, routineId: routineId) }
                        return data(store.routine(routine, id: routineId))
                    }
                }
            }
            guard pauses else { return }
            let path = "/bots/\(scoutBotId)"
            // Scout as the person left it: renamed, paused, or both.
            let current: @Sendable () -> Data = {
                var detail = object(scoutDetail)
                for (key, value) in store.identity { detail[key] = value }
                if store.isPaused {
                    detail["paused"] = true
                    detail["sessionState"] = "paused"
                }
                return data(detail)
            }
            responder.reply(instanceId: id, path: path, status: 200) { _ in current() }
            responder.reply(instanceId: id, method: "PATCH", path: path, status: 200) { _, body in
                let change = (try? JSONSerialization.jsonObject(with: body)) as? [String: Any] ?? [:]
                for key in ["name", "purpose"] {
                    if let value = change[key] as? String { store.setIdentity(value, for: key) }
                }
                return current()
            }
            responder.reply(instanceId: id, method: "POST", path: "\(path)/pause", status: 200) { _, _ in
                store.setPaused(true)
                return data(["state": "paused", "interrupted": false])
            }
            responder.reply(instanceId: id, method: "DELETE", path: "\(path)/pause", status: 200) { _, _ in
                store.setPaused(false)
                return data(["state": "idle", "interrupted": false])
            }
        }

        // MARK: State

        /// What the person changed on this demo Mac since launch.
        private final class Store: Sendable {
            private let state = Mutex<
                (
                    enabled: [String: Bool], revisions: [String: Int], paused: Bool, identity: [String: String]
                )
            >(([:], [:], false, [:]))

            var isPaused: Bool { state.withLock { $0.paused } }

            /// Scout's name and subtitle as last saved, by detail key.
            var identity: [String: String] { state.withLock { $0.identity } }

            func setIdentity(_ value: String, for key: String) {
                state.withLock { $0.identity[key] = value }
            }

            func setPaused(_ paused: Bool) {
                state.withLock { $0.paused = paused }
            }

            func setEnabled(_ enabled: Bool, routineId: String) {
                state.withLock {
                    $0.enabled[routineId] = enabled
                    $0.revisions[routineId, default: 2] += 1
                }
            }

            /// The routine as stored, with any switch the person flipped.
            func routine(_ json: Data, id: String) -> [String: Any] {
                var routine = AidenDemoBotProfile.object(json)
                let (enabled, revision) = state.withLock { ($0.enabled[id], $0.revisions[id]) }
                if let enabled { routine["enabled"] = enabled }
                if let revision { routine["revision"] = "routine_revision_\(revision)" }
                return routine
            }
        }

        // MARK: Shapes

        /// A second routine for Scout, switched off, so the profile shows both states.
        private static func weeklyReview(botId: String) -> [String: Any] {
            let formatter = ISO8601DateFormatter()
            formatter.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
            return [
                "id": "routine_weekly_review", "botId": botId, "name": "Weekly review",
                "message": "Sum up the week and what is still open.",
                "schedule": ["kind": "weekly", "days": [1], "time": "09:00"],
                "timezone": TimeZone.current.identifier, "label": "Mondays at 9:00 AM", "enabled": false,
                "updatedAt": formatter.string(from: Date().addingTimeInterval(-6 * 86_400)),
                "revision": "routine_revision_2",
            ]
        }

        private static func catalog() -> [String: Any] {
            func option(_ id: String, _ label: String) -> [String: Any] {
                ["id": id, "label": label, "available": true]
            }
            return [
                "revision": "catalog_demo_profile",
                "providers": [
                    [
                        "id": "provider_demo", "label": "Demo provider", "available": true,
                        "models": [
                            ["id": "model_demo", "label": "Demo model", "available": true, "supportsImages": true]
                        ],
                    ]
                ],
                "fileScopes": [
                    ["id": "scope_home", "label": "Its own folder", "available": true, "kind": "bot_home"]
                ],
                "shellAvailable": false,
                "connections": [
                    option("connection_reminders", "Reminders"), option("connection_calendar", "Calendar"),
                ],
                "skills": [],
                "skillsEnabled": false,
                "otherCapabilities": [option("capability_web", "Web search")],
            ]
        }

        private static func data(_ value: Any) -> Data {
            (try? JSONSerialization.data(withJSONObject: value, options: [.sortedKeys])) ?? Data("{}".utf8)
        }

        private static func object(_ json: Data) -> [String: Any] {
            (try? JSONSerialization.jsonObject(with: json)) as? [String: Any] ?? [:]
        }
    }
#endif
