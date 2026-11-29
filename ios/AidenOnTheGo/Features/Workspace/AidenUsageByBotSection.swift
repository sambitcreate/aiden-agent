import SwiftUI

/// By Bot on the Usage page: each Bot's spend this billing month, with its
/// avatar, most spent first. It shows only where a computer in scope gives
/// spend by Bot, and holds skeleton rows while the first answer is on its way.
struct AidenUsageByBotSection: View {
    let section: AidenUsageBotSection

    var body: some View {
        switch section {
        case .hidden:
            EmptyView()
        case .loading:
            AidenSettingsSection("By Bot", footer: "Each Bot’s spend this billing month.") {
                ForEach(0..<2, id: \.self) { index in
                    AidenSkeletonRow(showsIcon: true, titleWidth: [0.45, 0.35][index], showsSubtitle: false)
                }
            }
            .accessibilityElement(children: .ignore)
            .accessibilityLabel("Loading spend by Bot")
        case let .rows(rows):
            AidenSettingsSection("By Bot", footer: "Each Bot’s spend this billing month.") {
                ForEach(rows) { row in
                    AidenAvatarValueRow(
                        avatar: row.avatar,
                        name: row.name,
                        subtitle: row.detail().map { "\($0)" },
                        value: "\(row.amount())"
                    )
                    .accessibilityIdentifier("usage-bot-\(row.id)")
                }
            }
        }
    }
}
