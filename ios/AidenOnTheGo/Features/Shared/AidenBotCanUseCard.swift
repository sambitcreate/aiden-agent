import SwiftUI

/// What a Bot may reach, as a Bot profile's "Can use" section shows it.
enum AidenBotCapabilityAccess: Sendable, CaseIterable {
    case allowed
    case asksFirst
    case off

    var title: LocalizedStringKey {
        switch self {
        case .allowed: "Allowed"
        case .asksFirst: "Asks first"
        case .off: "Off"
        }
    }

    /// Asks-first is the one worth a glance, so it alone takes a tinted chip.
    var tone: AidenStatusTone? {
        switch self {
        case .asksFirst: .warning
        case .allowed, .off: nil
        }
    }
}

/// One tool or place in the "Can use" card: Calendar, Files, Web, a connector.
struct AidenBotCapabilityItem: Identifiable, Equatable, Sendable {
    let id: String
    let symbol: String
    let title: String
    /// Nil when the page doesn't know whether it asks first: the row shows
    /// the name alone rather than guess.
    let access: AidenBotCapabilityAccess?
}

/// A Bot profile's "Can use" section: each tool with its access at the
/// trailing edge, and a Manage row that opens the full permissions page.
/// Items past `limit` fold into the Manage row's count.
struct AidenBotCanUseCard: View {
    let items: [AidenBotCapabilityItem]
    var limit = 4
    var onManage: (() -> Void)?

    init(items: [AidenBotCapabilityItem], limit: Int = 4, onManage: (() -> Void)? = nil) {
        self.items = items
        self.limit = limit
        self.onManage = onManage
    }

    var body: some View {
        let shown = Array(items.prefix(max(limit, 0)))
        let hidden = items.count - shown.count
        AidenSettingsSection("Can use") {
            if items.isEmpty {
                AidenSettingsRow(icon: "hand.raised", title: "Nothing yet", subtitle: "This Bot only chats.")
            }
            ForEach(shown) { item in
                if let access = item.access, let tone = access.tone {
                    AidenSettingsRow(
                        icon: item.symbol, title: "\(item.title)", accessory: .chip(access.title, tone: tone))
                } else if let access = item.access {
                    AidenSettingsRow(icon: item.symbol, title: "\(item.title)", accessory: .value(access.title))
                } else {
                    AidenSettingsRow(icon: item.symbol, title: "\(item.title)")
                }
            }
            if let onManage {
                AidenSettingsRow(
                    icon: "slider.horizontal.3",
                    title: "Manage",
                    accessory: hidden > 0 ? .valueChevron("\(hidden) more") : .chevron,
                    action: onManage
                )
            }
        }
    }
}

#Preview("Can use") {
    ScrollView {
        AidenBotCanUseCard(
            items: [
                AidenBotCapabilityItem(id: "calendar", symbol: "calendar", title: "Calendar", access: .allowed),
                AidenBotCapabilityItem(id: "files", symbol: "folder", title: "Files", access: .asksFirst),
                AidenBotCapabilityItem(id: "web", symbol: "globe", title: "Web", access: .allowed),
                AidenBotCapabilityItem(id: "mail", symbol: "envelope", title: "Mail", access: .off),
                AidenBotCapabilityItem(
                    id: "computer", symbol: "desktopcomputer", title: "Computer", access: .asksFirst),
            ],
            onManage: {}
        )
        .padding()
    }
}
