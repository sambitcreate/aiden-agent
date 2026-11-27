import SwiftUI

/// A scheduled task as a row of the Scheduled list: its name and, at the
/// trailing edge, its switch, or "Running" or "Failed" in words. Tapping the
/// name opens it; the switch is its own control beside that button, never
/// nested inside it. The switch moves as soon as it's flipped: the caller
/// saves in the background and passes the wanted value back as `enabled`.
struct AidenScheduledTaskRow: View {
    /// What the trailing edge shows.
    enum Status: Equatable, Sendable {
        case toggle(isOn: Bool)
        case running
        case failed

        /// Running wins. A switch the person just flipped stays a switch at
        /// the value they chose until the save settles. Otherwise a task
        /// that's on and whose last run failed says so, and everything else
        /// is its switch.
        static func resolve(_ task: AidenScheduledTask, enabled pending: Bool? = nil) -> Status {
            if task.running { return .running }
            if let pending { return .toggle(isOn: pending) }
            if task.enabled, task.lastResult == .error { return .failed }
            return .toggle(isOn: task.enabled)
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
        HStack(spacing: 0) {
            Button(action: onOpen) {
                HStack(spacing: AidenSpacing.m) {
                    if let icon {
                        Image(systemName: icon)
                            .aidenType(.rowTitle)
                            .foregroundStyle(palette.secondary)
                            .frame(width: AidenSettingsTokens.iconColumnWidth)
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
        }
        .aidenSeparatorInset(AidenSettingsTokens.separatorInset(iconColumn: icon == nil ? nil : AidenSettingsTokens.iconColumnWidth))
    }

    @ViewBuilder private var trailing: some View {
        switch status {
        case let .toggle(isOn):
            Toggle(isOn: Binding(get: { isOn }, set: onToggle)) {
                Text(verbatim: name)
            }
            .labelsHidden()
            .aidenSwitchStyle()
            .disabled(!canToggle)
        case .running:
            Text("Running")
                .aidenType(.rowValue)
                .foregroundStyle(palette.secondary)
                .accessibilityHidden(true)
        case .failed:
            Text("Failed")
                .aidenType(.rowValue)
                .foregroundStyle(palette.dangerText)
                .accessibilityHidden(true)
        }
    }

    private var accessibilityStatus: Text {
        switch status {
        case .toggle: Text("")
        case .running: Text("Running")
        case .failed: Text("Last run failed")
        }
    }
}

#Preview("Scheduled task rows") {
    AidenGroupedCard {
        AidenScheduledTaskRow(name: "Morning briefing", icon: nil, status: .toggle(isOn: true), onOpen: {}, onToggle: { _ in })
        AidenScheduledTaskRow(name: "Triage crash reports", icon: nil, status: .running, onOpen: {}, onToggle: { _ in })
        AidenScheduledTaskRow(name: "Nightly test sweep", icon: nil, status: .failed, onOpen: {}, onToggle: { _ in })
        AidenScheduledTaskRow(name: "Weekly report", detail: "Off", status: .toggle(isOn: false), onOpen: {}, onToggle: { _ in })
    }
    .padding()
}
