#if DEBUG
import Foundation
import Synchronization

/// With `-AidenDemoBotWork`, a `full` demo machine also keeps watches, open
/// work, routine models and a Bot's files, and takes new, changed and deleted
/// routines. Everything lasts until the app quits. Shapes follow the fixtures
/// `bot-watches.json`, `bot-open-work.json` and `bot-routine-models.json`.
enum AidenDemoBotWork {
    static var isRequested: Bool { ProcessInfo.processInfo.arguments.contains("-AidenDemoBotWork") }

    static let capabilities: [AidenRemoteCapability] = [.botWatches, .botOpenWork, .botRoutineModels]

    /// The Mac forgets everything when the app quits, so a draft or an unsettled
    /// request kept from an earlier launch would be about things it never had.
    @MainActor
    static func forgetDrafts(instanceIds: [String]) {
        for id in instanceIds {
            AidenBotWatchDraftStore.shared.purge(instanceID: id)
            AidenBotOpenWorkDraftStore.shared.purge(instanceID: id)
            AidenBotRoutineControlStore.shared.purge(instanceID: id)
        }
    }

    /// Routes match whole paths, so what a person adds takes one of these ids.
    private static let spareRoutineIds = (1...8).map { "routine_added_\($0)" }

    static func register(
        instanceId id: String, botIds: [String], routines: [String: [[String: Any]]], responder: AidenDemoResponder
    ) {
        for botId in botIds {
            registerRoutines(instanceId: id, botId: botId, routines: routines[botId] ?? [], responder: responder)
            registerModels(instanceId: id, botId: botId, routines: routines[botId] ?? [], responder: responder)
            registerWatches(instanceId: id, botId: botId, responder: responder)
            registerOpenWork(instanceId: id, botId: botId, responder: responder)
            registerFiles(instanceId: id, chatId: "chat_\(botId)", responder: responder)
        }
    }

    // MARK: Files

    private static func registerFiles(instanceId id: String, chatId: String, responder: AidenDemoResponder) {
        func handle(_ name: String) -> String { "file_" + name.padding(toLength: 43, withPad: "0", startingAt: 0) }
        let words = [
            ("lisbon", "Trips/Lisbon.md", "# Lisbon\n\nThursday to Sunday, hand luggage only.\n\n- Hotel: three nights\n- Airport transfer booked\n"),
            ("packing", "Trips/Packing list.txt", "Passport\nCharger\nRain jacket\n"),
            ("receipts", "Receipts/October.csv", "date,what,amount\n2026-10-04,Train,48.00\n2026-10-11,Hotel,212.50\n"),
        ]
        let store = Store(words.map { name, path, content in
            ["id": handle(name), "displayPath": path, "content": content, "version": "version_1", "truncated": false]
        })
        let path = "/bot-conversations/\(chatId)/files"
        responder.reply(instanceId: id, path: path, status: 200) { _ in
            let folders = ["Receipts", "Trips"].map { ["id": handle("folder_" + $0), "displayPath": $0, "name": $0, "kind": "directory"] }
            let files = store.all.map { file -> [String: Any] in
                let path = file["displayPath"] as? String ?? ""
                return ["id": file["id"] ?? "", "displayPath": path, "name": path.split(separator: "/").last.map(String.init) ?? path,
                        "kind": "file", "size": (file["content"] as? String ?? "").utf8.count]
            }
            return data(["snapshotId": "snapshot_1", "entries": folders + files, "truncated": false,
                         "maxEntries": 4_000, "maxDepth": 20])
        }
        for (name, _, _) in words {
            let fileId = handle(name)
            responder.reply(instanceId: id, path: "\(path)/\(fileId)", status: 200) { _ in data(store[fileId] ?? [:]) }
            responder.reply(instanceId: id, method: "PUT", path: "\(path)/\(fileId)", status: 200) { _, body in
                var file = store[fileId] ?? [:]
                file["content"] = object(body)["content"]
                file["version"] = "version_\(UUID().uuidString)"
                return data(store.put(file))
            }
        }
    }

    // MARK: Routines

    private static func registerRoutines(
        instanceId id: String, botId: String, routines: [[String: Any]], responder: AidenDemoResponder
    ) {
        let store = Store(routines)
        let path = "/bots/\(botId)/routines"
        responder.reply(instanceId: id, path: path, status: 200) { _ in data(["routines": store.all]) }
        responder.reply(instanceId: id, method: "POST", path: path, status: 201) { _, body in
            let taken = Set(store.all.compactMap { $0["id"] as? String })
            var routine = object(body)
            routine["id"] = spareRoutineIds.first { !taken.contains($0) } ?? "routine_added_1"
            routine["botId"] = botId
            routine["enabled"] = true
            return data(store.put(settled(routine)))
        }
        for routineId in routines.compactMap({ $0["id"] as? String }) + spareRoutineIds {
            responder.reply(instanceId: id, method: "PATCH", path: "\(path)/\(routineId)", status: 200) { _, body in
                data(store.put(settled((store[routineId] ?? [:]).merging(object(body)) { $1 })))
            }
            responder.reply(instanceId: id, method: "DELETE", path: "\(path)/\(routineId)", status: 204) { _, _ in
                store.remove(routineId)
                return Data()
            }
        }
    }

    /// A routine as the computer hands it back: its schedule in words, and a new revision.
    private static func settled(_ routine: [String: Any]) -> [String: Any] {
        var routine = routine
        routine["timezone"] = routine["timezone"] ?? TimeZone.current.identifier
        routine["label"] = words(routine["schedule"] as? [String: Any] ?? [:])
        routine["updatedAt"] = iso(Date())
        routine["revision"] = "routine_revision_\(UUID().uuidString)"
        return routine
    }

    private static func words(_ schedule: [String: Any]) -> String {
        let clock = schedule["time"] as? String ?? "09:00"
        let parts = clock.split(separator: ":").compactMap { Int($0) }
        let date = Calendar.current.date(bySettingHour: parts.first ?? 9, minute: parts.last ?? 0, second: 0, of: Date())
        let time = (date ?? Date()).formatted(date: .omitted, time: .shortened)
        switch schedule["kind"] as? String {
        case "once": return "Once on \(schedule["date"] as? String ?? "") at \(time)"
        case "weekdays": return "Weekdays at \(time)"
        case "weekly":
            let names = Calendar.current.weekdaySymbols
            let days = (schedule["days"] as? [Int] ?? []).compactMap { names.indices.contains($0) ? "\(names[$0])s" : nil }
            return "\(days.joined(separator: ", ")) at \(time)"
        case "monthly": return "Day \(schedule["day"] as? Int ?? 1) of every month at \(time)"
        default: return "Every day at \(time)"
        }
    }

    // MARK: Routine models

    private static func registerModels(
        instanceId id: String, botId: String, routines: [[String: Any]], responder: AidenDemoResponder
    ) {
        let path = "/bots/\(botId)/routine-models"
        let named = routines.compactMap { routine -> (String, String)? in
            guard let id = routine["id"] as? String, let name = routine["name"] as? String else { return nil }
            return (id, name)
        }
        let watches = watches(botId: botId).compactMap { watch -> (String, String)? in
            guard let id = watch["id"] as? String, let name = watch["name"] as? String else { return nil }
            return (id, name)
        }
        let directory = data(["botId": botId, "routines": named.map { ["id": $0.0, "name": $0.1, "kind": "scheduled"] }
            + watches.map { ["id": $0.0, "name": $0.1, "kind": "watch"] }])
        responder.reply(instanceId: id, path: path, status: 200, json: directory)
        let runs = data(runs())
        for routineId in named.map(\.0) + watches.map(\.0) + spareRoutineIds {
            let store = Store([["id": routineId, "botId": botId, "routineId": routineId, "revision": "model_settings_1",
                                "selection": ["mode": "inherit"], "updatedAt": milliseconds(Date())]])
            let settings: @Sendable () -> [String: Any] = {
                var settings = store[routineId] ?? [:]
                settings["id"] = nil
                return settings
            }
            responder.reply(instanceId: id, path: "\(path)/\(routineId)", status: 200) { _ in data(settings()) }
            responder.reply(instanceId: id, path: "\(path)/\(routineId)/catalog", status: 200, json: data(catalog()))
            responder.reply(
                instanceId: id, path: "\(path)/\(routineId)/runs", status: 200,
                json: spareRoutineIds.contains(routineId) ? Data("[]".utf8) : runs
            )
            responder.reply(instanceId: id, method: "POST", path: "\(path)/\(routineId)", status: 200) { _, body in
                let request = object(body)
                var next = store[routineId] ?? [:]
                next["selection"] = request["selection"]
                next["lastMutationId"] = request["mutationId"]
                next["revision"] = "model_settings_\(UUID().uuidString)"
                next["updatedAt"] = milliseconds(Date())
                store.put(next)
                return data(["ok": true, "settings": settings(), "mutationId": request["mutationId"] ?? "", "replayed": false])
            }
        }
    }

    private static func catalog() -> [String: Any] {
        func model(_ id: String, _ label: String, images: Bool, thinking: [String]) -> [String: Any] {
            ["id": id, "label": label, "available": true, "supportsImages": images, "thinkingLevels": thinking]
        }
        return ["revision": "catalog_1", "providers": [
            ["id": "provider_demo", "label": "Demo provider", "available": true, "models": [
                model("model_demo", "Demo model", images: true, thinking: ["low", "medium", "high"]),
                model("model_demo_fast", "Demo model Fast", images: true, thinking: ["off", "low"]),
            ]],
            ["id": "provider_backup", "label": "Other provider", "available": true, "models": [
                model("model_writer", "Writer", images: false, thinking: ["off"]),
            ]],
            ["id": "provider_waiting", "label": "Third provider", "available": false, "models": [
                model("model_reader", "Reader", images: false, thinking: ["low"]),
            ]],
        ]]
    }

    private static func runs() -> [[String: Any]] {
        let chosen: [String: Any] = ["providerId": "provider_demo", "modelId": "model_demo", "thinkingLevel": "medium"]
        let backup: [String: Any] = ["providerId": "provider_backup", "modelId": "model_writer", "thinkingLevel": "off"]
        return (0..<3).map { day in
            let fellBack = day == 2
            let admitted = milliseconds(Date()) - (day * 86_400 + 1_800) * 1_000
            var model: [String: Any] = [
                "chosen": chosen, "actual": fellBack ? backup : chosen,
                "providerLabel": fellBack ? "Other provider" : "Demo provider", "modelLabel": fellBack ? "Writer" : "Demo model",
                "chosenProviderLabel": "Demo provider", "chosenModelLabel": "Demo model",
            ]
            if fellBack { model["fallbackReason"] = "model_unavailable" }
            return [
                "runId": "routine:scheduled:demo_\(day)", "submissionId": "\(100 + day)", "admittedAt": admitted,
                "scheduledFor": admitted - 2_000, "startedAt": admitted + 1_000, "timezone": TimeZone.current.identifier,
                "triggerKind": "scheduled", "model": model,
            ]
        }
    }

    // MARK: Watches

    private static func registerWatches(instanceId id: String, botId: String, responder: AidenDemoResponder) {
        let store = Store(watches(botId: botId))
        let path = "/bots/\(botId)/watches"
        responder.reply(instanceId: id, path: path, status: 200) { _ in
            data(["supported": true, "templates": templates, "watches": store.all])
        }
        responder.reply(instanceId: id, method: "POST", path: "\(path)/sources", status: 200, json: data(
            ["choices": choices, "unavailableReasons": [String]()]
        ))
        responder.reply(instanceId: id, method: "POST", path: "\(path)/test", status: 200) { _, _ in
            data(["checkedAt": milliseconds(Date()), "result": "changed", "itemCount": 2, "changeCount": 1,
                  "preview": ["Your flight is ready for check-in", "Gate change for Thursday"]])
        }
        let saved: @Sendable ([String: Any], [String: Any]) -> [String: Any] = { old, request in
            let condition = request["condition"] as? [String: Any] ?? [:]
            let choice = choices.first { $0["id"] as? String == request["sourceChoiceId"] as? String }
            var watch = old
            for key in ["name", "prompt", "everyMinutes", "condition"] { watch[key] = request[key] }
            watch["templateId"] = condition["kind"] as? String == "calendar" ? "calendar_upcoming" : "mail_messages"
            if let choice { watch["source"] = choice.filter { ["providerLabel", "accountLabel", "resourceLabel"].contains($0.key) } }
            return watch
        }
        // A new watch takes the request's own id, so its routes start there.
        responder.reply(instanceId: id, method: "POST", path: path, status: 201) { [weak responder] _, body in
            let request = object(body)
            let watchId = (request["mutationId"] as? String ?? UUID().uuidString).lowercased()
            if let responder { registerWatch(watchId, instanceId: id, path: path, store: store, saved: saved, responder: responder) }
            return data(store.put(revised(saved(
                ["id": watchId, "botId": botId, "enabled": true, "state": "waiting"], request
            ))))
        }
        for watchId in store.all.compactMap({ $0["id"] as? String }) {
            registerWatch(watchId, instanceId: id, path: path, store: store, saved: saved, responder: responder)
        }
    }

    private static func registerWatch(
        _ watchId: String, instanceId id: String, path: String, store: Store,
        saved: @escaping @Sendable ([String: Any], [String: Any]) -> [String: Any], responder: AidenDemoResponder
    ) {
        responder.reply(instanceId: id, method: "PATCH", path: "\(path)/\(watchId)", status: 200) { _, body in
            data(store.put(revised(saved(store[watchId] ?? [:], object(body)))))
        }
        responder.reply(instanceId: id, method: "POST", path: "\(path)/\(watchId)/enabled", status: 200) { _, body in
            var watch = store[watchId] ?? [:]
            let enabled = object(body)["enabled"] as? Bool ?? true
            watch["enabled"] = enabled
            watch["state"] = enabled ? "unchanged" : "paused"
            return data(store.put(revised(watch)))
        }
        responder.reply(instanceId: id, method: "POST", path: "\(path)/\(watchId)/run", status: 200) { _, _ in
            let watch = store.put(revised(store[watchId] ?? [:]))
            return data(["id": watchId, "revision": watch["revision"] ?? "", "admitted": true])
        }
        responder.reply(instanceId: id, method: "DELETE", path: "\(path)/\(watchId)", status: 200) { _, _ in
            store.remove(watchId)
            return data(["id": watchId, "revision": "deleted:\(ticket())", "removed": true])
        }
    }

    private static func watches(botId: String) -> [[String: Any]] {
        let now = milliseconds(Date())
        func watch(
            _ id: String, _ name: String, _ prompt: String, template: String, condition: [String: Any], minutes: Int,
            state: String, source: Int
        ) -> [String: Any] {
            [
                "id": id, "botId": botId, "revision": "\(now)", "name": name, "prompt": prompt, "templateId": template,
                "condition": condition, "everyMinutes": minutes,
                "source": choices[source].filter { ["providerLabel", "accountLabel", "resourceLabel"].contains($0.key) },
                "enabled": true, "state": state, "lastCheckAt": now - 240_000, "nextCheckAt": now + 660_000,
            ]
        }
        return [
            watch("11111111-1111-4111-8111-111111111111", "Check-in emails", "Check me in and file the boarding pass.",
                  template: "mail_messages", condition: ["kind": "email", "subject": "check-in", "unreadOnly": true],
                  minutes: 15, state: "unchanged", source: 0),
            watch("22222222-2222-4222-8222-222222222222", "Trips in the next day", "Remind me what to pack and when to leave.",
                  template: "calendar_upcoming",
                  condition: ["kind": "calendar", "lookAheadMinutes": 1440, "timezone": TimeZone.current.identifier],
                  minutes: 30, state: "changed", source: 1),
        ]
    }

    private static let choices: [[String: Any]] = [
        ["id": "33333333-3333-4333-8333-333333333333", "templateId": "mail_messages", "providerLabel": "Mail",
         "accountLabel": "person@example.test", "resourceLabel": "Inbox", "available": true],
        ["id": "44444444-4444-4444-8444-444444444444", "templateId": "calendar_upcoming", "providerLabel": "Calendar",
         "accountLabel": "person@example.test", "resourceLabel": "Trips", "available": true],
    ]

    private static let templates: [[String: Any]] = [
        ["id": "mail_messages", "kind": "email", "title": "Mail messages",
         "description": "New messages and meaningful changes in one mailbox.", "available": true, "intervals": [15, 30, 60]],
        ["id": "calendar_upcoming", "kind": "calendar", "title": "Upcoming calendar events",
         "description": "Timed events entering an upcoming window.", "available": true, "intervals": [15, 30, 60]],
    ]

    // MARK: Open work

    private static func registerOpenWork(instanceId id: String, botId: String, responder: AidenDemoResponder) {
        let store = Store(openWork())
        let undo = Store([])
        let revision = Mutex(1)
        let path = "/bots/\(botId)/open-work"
        let snapshot: @Sendable () -> [String: Any] = {
            ["botId": botId, "revision": "snapshot-\(revision.withLock { $0 })", "items": store.all,
             "undo": undo.all.compactMap { $0["option"] as? [String: Any] }]
        }
        for item in openWork() {
            guard let itemId = item["id"] as? String else { continue }
            for (kind, title, text) in [
                ("source", "Source request", "Keep an eye on this one until it is settled."),
                ("result", "Result", "Everything is moved. Nothing was left behind."),
            ] {
                responder.reply(instanceId: id, path: "\(path)/\(itemId)/evidence/\(kind)", status: 200, json: data([
                    "itemId": itemId, "kind": kind, "submissionId": "10", "entryId": kind == "source" ? "11" : "12",
                    "title": title, "text": text, "truncated": false, "createdAt": milliseconds(Date()) - 3_600_000,
                ]))
            }
        }
        responder.reply(instanceId: id, path: path, status: 200) { _ in data(snapshot()) }
        responder.reply(instanceId: id, method: "POST", path: path, status: 200) { _, body in
            let request = object(body)
            let mutationId = request["mutationId"] as? String ?? ""
            let now = milliseconds(Date())
            var itemId = request["id"] as? String ?? ""
            var stop: [String: Any]?
            switch request["action"] as? String {
            case "add":
                itemId = UUID().uuidString.lowercased()
                store.put(workItem(itemId, request["title"] as? String ?? "", note: request["note"] as? String ?? "", at: now))
            case "undo":
                if let kept = undo[request["undoOf"] as? String ?? ""], let item = kept["item"] as? [String: Any] {
                    itemId = item["id"] as? String ?? ""
                    store.put(item)
                    undo.remove(request["undoOf"] as? String ?? "")
                }
            default:
                var item = store[itemId] ?? [:]
                let before = item
                let action = request["action"] as? String ?? ""
                for (key, value) in request["patch"] as? [String: Any] ?? [:] { item[key] = value }
                if action == "dismiss" || action == "stop_and_dismiss" { item["state"] = "dismissed" }
                if action.hasPrefix("stop") {
                    item["execution"] = ["state": "idle", "canStop": false, "blockedReason": "not_linked"]
                    stop = ["mutationId": mutationId, "state": "stopped", "requestedAt": now, "finishedAt": now]
                    item["lastStop"] = stop
                }
                if item["state"] as? String != "waiting" { item["waitingReason"] = nil }
                if item["state"] as? String == "done" { item["completion"] = ["by": "person", "at": now] } else { item["completion"] = nil }
                item["revision"] = "item-\(UUID().uuidString)"
                item["updatedAt"] = now
                store.put(item)
                undo.removeAll { ($0["option"] as? [String: Any])?["itemId"] as? String == itemId }
                if !action.hasPrefix("stop") {
                    undo.put(["id": mutationId, "item": before, "option": [
                        "mutationId": mutationId, "itemId": itemId, "expectedRevision": item["revision"] ?? "",
                        "expiresAt": now + 86_400_000,
                    ]])
                }
            }
            revision.withLock { $0 += 1 }
            var result: [String: Any] = [
                "ok": true, "mutationId": mutationId, "replayed": false, "itemId": itemId, "snapshot": snapshot(),
            ]
            if let option = undo[mutationId]?["option"] { result["undo"] = option }
            if let stop { result["stop"] = stop }
            return data(result)
        }
    }

    private static func openWork() -> [[String: Any]] {
        let now = milliseconds(Date())
        let link: [String: Any] = ["kind": "source", "submissionId": "10", "entryId": "11"]
        var receipts = workItem("51111111-1111-4111-8111-111111111111", "Add up the Lisbon hotel receipts",
                                note: "Three nights. Leave out the minibar.", at: now)
        receipts["source"] = ["kind": "person", "submissionId": "10", "entryId": "11"]
        receipts["links"] = [link]
        receipts["execution"] = ["state": "running", "canStop": true]
        let tickets = workItem("52222222-2222-4222-8222-222222222222", "File October’s train tickets", note: "", at: now)
        var flight = workItem("53333333-3333-4333-8333-333333333333", "Claim the cancelled flight", note: "", at: now)
        flight["state"] = "waiting"
        flight["waitingReason"] = "Waiting for the airline’s reply"
        var passes = workItem("54444444-4444-4444-8444-444444444444", "Move old boarding passes", note: "", at: now)
        passes["state"] = "done"
        passes["completion"] = ["by": "bot", "at": now - 7_200_000, "result": ["submissionId": "10", "entryId": "12"]]
        return [receipts, tickets, flight, passes]
    }

    private static func workItem(_ id: String, _ title: String, note: String, at now: Int) -> [String: Any] {
        ["id": id, "revision": "item-\(UUID().uuidString)", "title": title, "note": note, "state": "open",
         "createdAt": now - 86_400_000, "updatedAt": now, "source": ["kind": "person"], "links": [[String: Any]](),
         "execution": ["state": "idle", "canStop": false, "blockedReason": "not_linked"]]
    }

    // MARK: State

    /// A list of objects by `id`, kept as JSON so it can cross threads.
    private final class Store: Sendable {
        private let state: Mutex<[Data]>

        init(_ objects: [[String: Any]]) { state = Mutex(objects.map(AidenDemoBotWork.data)) }

        var all: [[String: Any]] { state.withLock { $0 }.map(AidenDemoBotWork.object) }

        subscript(id: String) -> [String: Any]? { all.first { $0["id"] as? String == id } }

        @discardableResult
        func put(_ object: [String: Any]) -> [String: Any] {
            let json = AidenDemoBotWork.data(object)
            let id = object["id"] as? String
            state.withLock { list in
                if let index = list.firstIndex(where: { AidenDemoBotWork.object($0)["id"] as? String == id }) {
                    list[index] = json
                } else {
                    list.append(json)
                }
            }
            return object
        }

        func remove(_ id: String) { removeAll { $0["id"] as? String == id } }

        func removeAll(where isGone: ([String: Any]) -> Bool) {
            state.withLock { $0.removeAll { isGone(AidenDemoBotWork.object($0)) } }
        }
    }

    private static func revised(_ object: [String: Any]) -> [String: Any] {
        object.merging(["revision": ticket()]) { $1 }
    }

    /// A watch's revision is a number, and a later one is another number.
    private static func ticket() -> String { "\(Int(Date().timeIntervalSince1970 * 1_000_000))" }

    private static func milliseconds(_ date: Date) -> Int { Int(date.timeIntervalSince1970 * 1_000) }

    private static func iso(_ date: Date) -> String {
        let formatter = ISO8601DateFormatter()
        formatter.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        return formatter.string(from: date)
    }

    private static func data(_ value: Any) -> Data {
        (try? JSONSerialization.data(withJSONObject: value, options: [.sortedKeys])) ?? Data("{}".utf8)
    }

    private static func object(_ json: Data) -> [String: Any] {
        (try? JSONSerialization.jsonObject(with: json)) as? [String: Any] ?? [:]
    }
}
#endif
