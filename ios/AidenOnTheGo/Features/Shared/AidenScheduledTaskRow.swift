import SwiftUI

/// A scheduled task as a row of the Scheduled list: its name and, at the
/// trailing edge, its switch, with "Failed" beside it when the last run
/// failed, or "Running" in words while a run is out. Tapping the
/// name opens it; the switch is its own control beside that button, never
/// nested inside it. The switch moves as soon as it's flipped: the caller
/// saves in the background and passes the wanted value back as `enabled`.
struct AidenScheduledTaskRow: View {
    /// What the trailing edge shows.
    enum Status: Equatable, Sendable {
        /// The task's switch; `lastRunFailed` puts "Failed" beside it.
        case toggle(isOn: Bool, lastRunFailed: Bool = false)
        case running

        /// Running wins. Every other task keeps its switch, so it can always
        /// be paused or resumed from the list, at the value the person just
        /// chose while that save settles. A failed last run is said beside
        /// the switch, never in its place.
        static func resolve(_ task: AidenScheduledTask, enabled pending: Bool? = nil) -> Status {
            if task.running { return .running }
            return .toggle(isOn: pending ?? task.enabled, lastRunFailed: task.lastResult == .error)
        }
    }

    let name: String
    let detail: String?
    let icon: String?
    let status: Status
    /// False leaves the switch showing its value but not taking a flip, as
    /// offline or without write access. The name still opens the task.
    let canToggle: Bool
    let onOpen: () -> Void
    let onToggle: (Bool) -> Void

    @Environment(\.aidenPalette) private var palette
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    init(
        name: String,
        detail: String? = nil,
        icon: String? = "calendar.badge.clock",
        status: Status,
        canToggle: Bool = true,
        onOpen: @escaping () -> Void,
        onToggle: @escaping (Bool) -> Void
    ) {
        self.name = name
        self.detail = detail
        self.icon = icon
        self.status = status
        self.canToggle = canToggle
        self.onOpen = onOpen
        self.onToggle = onToggle
    }

    /// A row for a host's task. `enabled` is the value a flip is saving, if any.
    init(
        task: AidenScheduledTask,
        detail: String? = nil,
        icon: String? = "calendar.badge.clock",
        enabled: Bool? = nil,
        canToggle: Bool = true,
        onOpen: @escaping () -> Void,
        onToggle: @escaping (Bool) -> Void
    ) {
        self.init(
            name: task.name, detail: detail, icon: icon,
            status: Status.resolve(task, enabled: enabled), canToggle: canToggle,
            onOpen: onOpen, onToggle: onToggle
        )
    }

    var body: some View {
        // Accessibility sizes: the name takes the line, its switch goes under it.
        let stacked = dynamicTypeSize.isAccessibilitySize
        let layout = stacked
            ? AnyLayout(VStackLayout(alignment: .trailing, spacing: 0))
            : AnyLayout(HStackLayout(spacing: 0))
        layout {
            Button(action: onOpen) {
                HStack(spacing: AidenSpacing.m) {
                    if let icon {
                        Image(systemName: icon)
                            .aidenType(.rowTitle)
                            .foregroundStyle(palette.secondary)
                            .frame(minWidth: AidenSettingsTokens.iconColumnWidth)
                            .accessibilityHidden(true)
                    }
                    VStack(alignment: .leading, spacing: 2) {
                        Text(verbatim: name)
                            .aidenType(.rowTitle)
                            .foregroundStyle(palette.foreground)
                        if let detail {
                            Text(verbatim: detail)
                                .aidenType(.footnote)
                                .foregroundStyle(palette.secondary)
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
                .padding(.leading, AidenSettingsTokens.rowHPadding)
                .padding(.vertical, AidenSettingsTokens.rowVPadding)
                .frame(minHeight: AidenSettingsTokens.rowMinHeight)
                .contentShape(Rectangle())
            }
            .buttonStyle(AidenSettingsRowButtonStyle())
            .accessibilityElement(children: .combine)
            .accessibilityValue(accessibilityStatus)

            trailing
                .padding(.horizontal, AidenSettingsTokens.rowHPadding)
                .padding(.bottom, stacked ? AidenSettingsTokens.rowVPadding : 0)
        }
        .aidenSeparatorInset(AidenSettingsTokens.separatorInset(iconColumn: icon == nil ? nil : AidenSettingsTokens.iconColumnWidth))
    }

    @ViewBuilder private var trailing: some View {
        switch status {
        case let .toggle(isOn, lastRunFailed):
            HStack(spacing: AidenSpacing.m) {
                if lastRunFailed {
                    Text("Failed")
                        .aidenType(.rowValue)
                        .foregroundStyle(palette.dangerText)
                        .fixedSize()
                        .accessibilityHidden(true)
                }
                Toggle(isOn: Binding(get: { isOn }, set: onToggle)) {
                    Text(verbatim: name)
                }
                .labelsHidden()
                .aidenSwitchStyle()
                .disabled(!canToggle)
            }
        case .running:
            Text("Running")
                .aidenType(.rowValue)
                .foregroundStyle(palette.foreground)
                .fixedSize()
                .accessibilityHidden(true)
        }
    }

    private var accessibilityStatus: Text {
        switch status {
        case .toggle(_, lastRunFailed: true): Text("Last run failed")
        case .toggle: Text("")
        case .running: Text("Running")
        }
    }
}

#Preview("Scheduled task rows") {
    AidenGroupedCard {
        AidenScheduledTaskRow(name: "Morning briefing", icon: nil, status: .toggle(isOn: true), onOpen: {}, onToggle: { _ in })
        AidenScheduledTaskRow(name: "Triage crash reports", icon: nil, status: .running, onOpen: {}, onToggle: { _ in })
        AidenScheduledTaskRow(name: "Nightly test sweep", icon: nil, status: .toggle(isOn: false, lastRunFailed: true), onOpen: {}, onToggle: { _ in })
        AidenScheduledTaskRow(name: "Weekly report", detail: "Off", status: .toggle(isOn: false), onOpen: {}, onToggle: { _ in })
    }
    .padding()
}
