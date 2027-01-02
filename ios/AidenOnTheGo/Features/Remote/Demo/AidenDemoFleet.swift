#if DEBUG
    import Foundation

    /// The `fleet` scenario: everything `full` serves, plus the rest of a
    /// household's computers and a bigger Bot roster, for the new direction's
    /// Devices, Bots and Inbox screens.
    ///
    /// - The two `full` Macs answer exactly as in `full` (memory, routines,
    ///   workspaces with branches and an archived one, git status and diff,
    ///   scheduled tasks and usage with its top models). Their chat rows already
    ///   carry an approval and a question for the Inbox.
    /// - A build server that is asleep and a Bot computer that is off are paired
    ///   but unreachable, so every request to them fails as an offline machine's
    ///   does. `computers` says which is which, since the protocol has no word
    ///   for sleep: a lane draws "Asleep" or "Off" from it.
    /// - The studio Mac has four more Bots, each with its own tint and state.
    enum AidenDemoFleet {
        enum Kind: String, Sendable {
            case mac
            case server
            case botComputer = "bot-computer"

            var symbol: String {
                switch self {
                case .mac: "desktopcomputer"
                case .server: "server.rack"
                case .botComputer: "macwindow.on.rectangle"
                }
            }
        }

        enum Power: String, Sendable {
            case online, asleep, off

            var title: String {
                switch self {
                case .online: "Online"
                case .asleep: "Asleep"
                case .off: "Off"
                }
            }

            var tone: AidenStatusTone {
                switch self {
                case .online: .success
                case .asleep: .warning
                case .off: .neutral
                }
            }
        }

        struct Computer: Equatable, Sendable, Identifiable {
            let id: String
            let name: String
            let kind: Kind
            let power: Power
        }

        /// Every computer the scenario pairs, in the order the phone lists them.
        static let computers: [Computer] = [
            Computer(id: "studio", name: "Studio Mac", kind: .mac, power: .online),
            Computer(id: "laptop", name: "Laptop", kind: .mac, power: .online),
            Computer(id: "build", name: "Build Server", kind: .server, power: .asleep),
            Computer(id: "relay-computer", name: "Relay's computer", kind: .botComputer, power: .off),
        ]

        /// A Bot beyond `full`'s two, in a state those two don't show.
        struct ExtraBot: Sendable {
            let id: String
            let name: String
            let purpose: String
            let shape: AidenBotAvatarShape
            let color: AidenBotAvatarColor
            let health: AidenBotHealth
            let sessionState: AidenBotSessionStateKind
        }

        static let extraBots: [ExtraBot] = [
            ExtraBot(
                id: "bot_ledger", name: "Ledger", purpose: "Keeps the household budget tidy",
                shape: .squircle, color: .lilac, health: .ready, sessionState: .idle
            ),
            ExtraBot(
                id: "bot_quill", name: "Quill", purpose: "Drafts the weekly newsletter",
                shape: .hex, color: .coral, health: .degraded, sessionState: .needsModel
            ),
            ExtraBot(
                id: "bot_echo", name: "Echo", purpose: "Answers support email",
                shape: .drop, color: .sun, health: .ready, sessionState: .interrupted
            ),
            ExtraBot(
                id: "bot_atlas", name: "Atlas", purpose: "Plans trips and bookings",
                shape: .capsule, color: .graphite, health: .unavailable, sessionState: .unavailable
            ),
        ]

        /// Registers the extra Bots on a `full` machine, after `AidenDemoFull`
        /// has registered its own, so this list replaces that one.
        static func register(
            instanceId id: String,
            host: AidenDemoFull.Host,
            responder: AidenDemoResponder,
            baseBotList: Data,
            baseBotDetail: Data
        ) {
            let now = Date(timeIntervalSince1970: Date().timeIntervalSince1970.rounded(.down))
            var list = object(AidenDemoFull.botList(base: baseBotList, host: host, now: now))
            list["bots"] = (list["bots"] as? [[String: Any]] ?? []) + extraBots.map { summary($0, now: now) }
            responder.reply(instanceId: id, path: "/bots", status: 200, json: data(list))
            for bot in extraBots {
                let path = "/bots/\(bot.id)"
                responder.reply(
                    instanceId: id, path: path, status: 200, json: detail(bot, base: baseBotDetail, now: now))
                responder.reply(instanceId: id, method: "DELETE", path: path, status: 204, json: Data())
                responder.reply(
                    instanceId: id, path: "\(path)/session", status: 200, json: data(session(bot, now: now)))
                responder.reply(instanceId: id, path: "\(path)/memory", status: 200, json: data(memory(bot, now: now)))
                responder.reply(
                    instanceId: id, path: "\(path)/routines", status: 200, json: data(["routines": [Any]()]))
            }
        }

        // MARK: Shapes

        /// Revision 71 recency for the extra Bots: Ledger finished cleanly a
        /// little while ago (a Done tile), Quill last worked yesterday before its
        /// model went missing, and Echo and Atlas worked days ago.
        static func recency(_ bot: ExtraBot, now: Date) -> [String: Any] {
            let minutesAgo: Double =
                switch bot.id {
                case "bot_ledger": 25
                case "bot_quill": 26 * 60
                case "bot_echo": 2 * 24 * 60
                default: 4 * 24 * 60
                }
            return ["lastActiveAt": timestamp(now.addingTimeInterval(-minutesAgo * 60))]
        }

        private static func summary(_ bot: ExtraBot, now: Date) -> [String: Any] {
            var summary: [String: Any] = [
                "id": bot.id,
                "name": bot.name,
                "purpose": bot.purpose,
                "avatar": ["semantic": ["version": 1, "shape": bot.shape.rawValue, "color": bot.color.rawValue]],
                "health": bot.health.rawValue,
                "sessionState": bot.sessionState.rawValue,
                "createdAt": timestamp(now.addingTimeInterval(-12 * 86_400)),
                "updatedAt": timestamp(now.addingTimeInterval(-2 * 3_600)),
                "revision": "bot_revision_\(bot.id)",
            ]
            summary.merge(recency(bot, now: now)) { $1 }
            return summary
        }

        private static func detail(_ bot: ExtraBot, base: Data, now: Date) -> Data {
            var detail = object(base)
            detail.merge(summary(bot, now: now)) { $1 }
            // A Bot's detail never carries the list-only recency.
            detail["lastActiveAt"] = nil
            detail["lastTurnEnd"] = nil
            detail["instructions"] = "\(bot.purpose). Ask before sending anything on my behalf."
            if var access = detail["access"] as? [String: Any] {
                access["botId"] = bot.id
                detail["access"] = access
            }
            return data(detail)
        }

        private static func session(_ bot: ExtraBot, now: Date) -> [String: Any] {
            [
                "botId": bot.id,
                "epoch": "epoch_\(bot.id)",
                "seq": 2,
                "state": bot.sessionState.rawValue,
                "interrupted": bot.sessionState == .interrupted,
                "entries": [
                    [
                        "type": "message", "id": "entry_\(bot.id)_1", "role": "user",
                        "text": "Anything new today?",
                        "createdAt": timestamp(now.addingTimeInterval(-3 * 3_600)),
                    ]
                ],
                "hasOlder": false,
                "question": NSNull(),
                "approval": NSNull(),
            ]
        }

        private static func memory(_ bot: ExtraBot, now: Date) -> [String: Any] {
            let note = "\(bot.name) checks in at nine each morning."
            func group(_ target: String, _ texts: [String], limit: Int) -> [String: Any] {
                let used = texts.joined(separator: "\n§\n").utf16.count
                return [
                    "entries": texts.map { ["id": AidenDemoFull.hex16("\(target)\u{0}\($0)"), "text": $0] },
                    "usedChars": used,
                    "limitChars": limit,
                    "overBudget": used > limit,
                ]
            }
            return [
                "botId": bot.id,
                "revision": AidenDemoFull.hex16(note + bot.id),
                "readable": true,
                "memory": group("memory", [note], limit: 4_400),
                "user": group("user", [], limit: 2_750),
                "updatedAt": timestamp(now.addingTimeInterval(-86_400)),
            ]
        }

        private static func object(_ json: Data) -> [String: Any] {
            (try? JSONSerialization.jsonObject(with: json)) as? [String: Any] ?? [:]
        }

        private static func data(_ value: Any) -> Data {
            // Every value here is built above from literals, so serialization cannot fail.
            try! JSONSerialization.data(withJSONObject: value, options: [.sortedKeys])
        }

        private static func timestamp(_ date: Date) -> String {
            let formatter = ISO8601DateFormatter()
            formatter.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
            return formatter.string(from: date)
        }
    }
#endif
