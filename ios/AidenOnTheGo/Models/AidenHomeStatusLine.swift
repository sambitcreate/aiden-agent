import Foundation

/// The one line Home says about its computers, or nothing while all is well.
struct AidenHomeStatusLine: Equatable, Sendable {
    enum Action: Equatable, Sendable {
        case tryAgain
        /// Trying now: the button has done its job.
        case trying
    }

    struct Machine: Equatable, Sendable {
        let name: String
        let isOffline: Bool
        var isReconnecting = false
    }

    let text: String
    let action: Action?

    /// `isExplained` is for a page that already says what's wrong with the
    /// connection and how to mend it.
    static func resolve(
        machines: [Machine],
        hasChats: Bool,
        listState: AidenInboxListState,
        chatsFailed: Bool,
        botNewsFailed: Bool,
        isExplained: Bool = false
    ) -> Self? {
        guard !isExplained else { return nil }
        if listState == .allHidden {
            return Self(
                text: String(localized: "Every computer is hidden. Turn off Hide from Inbox on one to see its chats here."),
                action: nil
            )
        }
        let offline = machines.filter(\.isOffline)
        if !offline.isEmpty {
            let isTrying = offline.contains(where: \.isReconnecting)
            return Self(
                text: away(offline, of: machines.count, hasChats: hasChats), action: isTrying ? .trying : .tryAgain
            )
        }
        if case .failed = listState { return Self(text: String(localized: "Couldn’t get your chats."), action: .tryAgain) }
        if chatsFailed { return Self(text: String(localized: "Couldn’t refresh your chats."), action: .tryAgain) }
        if botNewsFailed { return Self(text: String(localized: "Couldn’t get news from your Bots."), action: .tryAgain) }
        return nil
    }

    private static func away(_ offline: [Machine], of count: Int, hasChats: Bool) -> String {
        guard offline.count == count else {
            return offline.count == 1
                ? String(localized: "\(offline[0].name) is offline.")
                : String(localized: "\(offline.count) computers are offline.")
        }
        let reach = count == 1
            ? String(localized: "Can’t reach \(offline[0].name).")
            : String(localized: "Can’t reach your computers.")
        return hasChats ? String(localized: "\(reach) Showing chats saved here.") : reach
    }
}

extension AidenMachineRoster {
    func statusMachines(under filter: AidenMachineFilter = .all) -> [AidenHomeStatusLine.Machine] {
        visible.filter { filter == .all || filter == .machine($0.instanceId) }.map { machine in
            let away = offline.first { $0.id == machine.instanceId }
            return .init(name: machine.name, isOffline: away != nil, isReconnecting: away?.isReconnecting ?? false)
        }
    }
}

/// What Home offers while there isn't a single chat yet.
struct AidenHomeSetup: Equatable, Sendable {
    let text: String
    var makesBot = false
    var addsWorkspace = false

    static func resolve(computers: [String], makesBot: Bool, addsWorkspace: Bool, hasField: Bool) -> Self? {
        guard let first = computers.first else { return nil }
        let connected = computers.count == 1
            ? String(localized: "\(first) is connected.")
            : String(localized: "Your computers are connected.")
        let next: String? = switch (hasField, makesBot || addsWorkspace) {
        case (true, true): String(localized: "Ask for anything below, or set something up first.")
        case (true, false): String(localized: "Ask for anything below.")
        case (false, _): nil
        }
        return Self(
            text: [connected, next].compactMap { $0 }.joined(separator: " "),
            makesBot: makesBot, addsWorkspace: addsWorkspace
        )
    }
}
