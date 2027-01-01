import Observation
import SwiftUI

protocol AidenBotAllowedTransport: Sendable {
    func botAllowed(botId: String, cursor: String?) async throws -> AidenBotAllowedList
    func removeBotAllowed(botId: String, entryId: String) async throws -> AidenBotAllowedList
}
extension AidenRemoteClient: AidenBotAllowedTransport {}

@MainActor @Observable
final class AidenBotAllowedModel {
    let botID: String
    private let transport: any AidenBotAllowedTransport
    private let isCurrent: @MainActor () -> Bool
    private(set) var entries: [AidenBotAllowedEntry] = []
    private(set) var hasLoaded = false
    private(set) var isLoading = false
    private(set) var removing: String?
    private(set) var error: String?
    /// The values above are this machine's, written only when they change.
    @ObservationIgnored private var machine = AidenBotAllowedMachine()

    init(botID: String, transport: any AidenBotAllowedTransport, isCurrent: @escaping @MainActor () -> Bool = { true }) {
        self.botID = botID
        self.transport = transport
        self.isCurrent = isCurrent
    }

    var countSummary: String? { hasLoaded ? (entries.isEmpty ? "Nothing yet" : "\(entries.count)") : nil }
    /// Nothing is listed, and the first list is still on its way.
    var isWaitingForFirstList: Bool { !hasLoaded && error == nil }

    func invalidate() { send(.cleared) }

    func load() async {
        guard isCurrent() else { return invalidate() }
        await run(send(.asked))
    }

    func remove(_ id: String) async {
        guard isCurrent() else { return }
        await run(send(.removeAsked(id)))
    }

    @discardableResult
    private func send(_ event: AidenBotAllowedMachine.Event) -> [AidenBotAllowedMachine.Effect] {
        let effects = machine.handle(event)
        let listed = machine.entries ?? []
        if entries != listed { entries = listed }
        if hasLoaded != (machine.entries != nil) { hasLoaded = machine.entries != nil }
        if isLoading != machine.isLoading { isLoading = machine.isLoading }
        if removing != machine.removing { removing = machine.removing }
        let message: String? = switch machine.failure {
        case nil: nil
        case .load: "Allowed without asking couldn’t be loaded. Please try again."
        case .remove: "That entry wasn’t removed. Please try again."
        }
        if error != message { error = message }
        return effects
    }

    private func run(_ effects: [AidenBotAllowedMachine.Effect]) async {
        for effect in effects {
            switch effect {
            case .load(let token):
                await answer(token) { [transport, botID] in try await transport.botAllowed(botId: botID, cursor: nil) }
            case .remove(let id, let token):
                await answer(token) { [transport, botID] in try await transport.removeBotAllowed(botId: botID, entryId: id) }
            }
        }
    }

    private func answer(_ token: AidenBotAllowedMachine.Token, _ ask: () async throws -> AidenBotAllowedList) async {
        do {
            let first = try await ask()
            let rows: [AidenBotAllowedEntry]
            do { rows = try await collect(first, token: token) }
            catch let AidenRemoteClientError.server(status, _) where status == 400 && mayGoOn(token) {
                // A stale/foreign snapshot is retried once from a fresh first page.
                rows = try await collect(try await transport.botAllowed(botId: botID, cursor: nil), token: token)
            }
            send(mayGoOn(token) ? .answered(token, rows) : .stopped(token))
        } catch {
            send(mayGoOn(token) ? .failed(token) : .stopped(token))
        }
    }

    private func mayGoOn(_ token: AidenBotAllowedMachine.Token) -> Bool {
        machine.isCurrent(token) && isCurrent() && !Task.isCancelled
    }

    /// Publish only a complete immutable cursor view, never a partial count.
    private func collect(_ first: AidenBotAllowedList, token: AidenBotAllowedMachine.Token) async throws -> [AidenBotAllowedEntry] {
        var page = first; var rows: [AidenBotAllowedEntry] = []; var ids = Set<String>(); var cursors = Set<String>()
        while true {
            guard mayGoOn(token), page.botId == botID else { throw CancellationError() }
            for row in page.entries {
                guard ids.insert(row.id).inserted else { throw AidenRemoteClientError.invalidResponse }
                rows.append(row)
            }
            guard let cursor = page.nextCursor else { return rows }
            guard cursors.insert(cursor).inserted, cursors.count <= 128 else { throw AidenRemoteClientError.invalidResponse }
            page = try await transport.botAllowed(botId: botID, cursor: cursor)
        }
    }
}

struct AidenBotAllowedView: View {
    @Bindable var model: AidenBotAllowedModel
    let botName: String
    let canWrite: Bool
    @Environment(\.aidenPalette) private var palette
    var body: some View {
        List {
            if let error = model.error {
                Section { Text(error).foregroundStyle(palette.danger); Button("Try Again") { Task { await model.load() } } }
            }
            if model.isWaitingForFirstList {
                Text("Loading allowed actions…").foregroundStyle(palette.secondary)
            } else if model.entries.isEmpty {
                Text("\(botName) asks before changes in your apps and on websites. Choose Always allow for \(botName) on a card to stop a question you keep answering.")
                    .foregroundStyle(palette.secondary)
            }
            ForEach(model.entries) { entry in
                VStack(alignment: .leading, spacing: 6) {
                    Text(verbatim: entry.what).foregroundStyle(palette.foreground).textSelection(.enabled)
                    Text("Added \(entry.addedAt.date.formatted(date: .abbreviated, time: .omitted))").font(.footnote).foregroundStyle(palette.secondary)
                    if let uses = entry.uses { Text(uses == 0 ? "Not used yet" : "Used \(uses) \(uses == 1 ? "time" : "times")").font(.footnote).foregroundStyle(palette.secondary) }
                    if model.removing == entry.id { Text("Removing…").font(.footnote).foregroundStyle(palette.secondary) }
                }
                .listRowBackground(palette.raised)
                .swipeActions(allowsFullSwipe: false) {
                    Button("Remove", role: .destructive) { Task { await model.remove(entry.id) } }
                        .disabled(!canWrite || model.removing != nil || model.isLoading)
                }
                .accessibilityElement(children: .combine)
                .accessibilityAction(named: "Remove") { if canWrite { Task { await model.remove(entry.id) } } }
            }
        }
        .scrollContentBackground(.hidden).background(palette.canvas.ignoresSafeArea())
        .navigationTitle("Allowed without asking").navigationBarTitleDisplayMode(.inline)
        .task { await model.load() }.refreshable { await model.load() }
    }
}
