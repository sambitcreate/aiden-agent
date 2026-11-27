import SwiftUI

/// A scheduled task as a row of the new Scheduled list: its name, when it
/// next runs, and at the trailing edge its switch, a running spinner, or a
/// Failed chip. Tapping the name opens it; the switch is its own control
/// beside that button, never nested inside it.
struct AidenScheduledTaskRow: View {
    /// What the trailing edge shows.
    enum Status: Equatable, Sendable {
        case toggle(isOn: Bool)
        case running
        case failed

        /// Running wins; a task that's on and whose last run failed says so;
        /// everything else is its switch.
        static func resolve(_ task: AidenScheduledTask) -> Status {
            if task.running { return .running }
            if task.enabled, task.lastResult == .error { return .failed }
            return .toggle(isOn: task.enabled)
        }
    }

    let name: String
    let detail: String?
    let status: Status
    var isPending = false
    let onOpen: () -> Void
    let onToggle: (Bool) -> Void

    @Environment(\.aidenPalette) private var palette

    init(name: String, detail: String?, status: Status, isPending: Bool = false, onOpen: @escaping () -> Void, onToggle: @escaping (Bool) -> Void) {
        self.name = name
        self.detail = detail
        self.status = status
        self.isPending = isPending
        self.onOpen = onOpen
        self.onToggle = onToggle
    }

    /// A row for a host's task, with `detail` as the caller's "Next: …" line.
    init(task: AidenScheduledTask, detail: String?, isPending: Bool = false, onOpen: @escaping () -> Void, onToggle: @escaping (Bool) -> Void) {
        self.init(name: task.name, detail: detail, status: Status.resolve(task), isPending: isPending, onOpen: onOpen, onToggle: onToggle)
    }

    var body: some View {
        HStack(spacing: 0) {
            Button(action: onOpen) {
                HStack(spacing: AidenSpacing.m) {
                    Image(systemName: "calendar.badge.clock")
                        .aidenType(.rowTitle)
                        .foregroundStyle(palette.secondary)
                        .frame(width: AidenSettingsTokens.iconColumnWidth)
                        .accessibilityHidden(true)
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
        .aidenSeparatorInset(AidenSettingsTokens.separatorLeadingInset)
    }

    @ViewBuilder private var trailing: some View {
        switch status {
        case let .toggle(isOn):
            Toggle(isOn: Binding(get: { isOn }, set: onToggle)) {
                Text(verbatim: name)
            }
            .labelsHidden()
            .aidenSwitchStyle()
            .disabled(isPending)
            .opacity(isPending ? 0.6 : 1)
        case .running:
            ProgressView()
                .controlSize(.small)
                .accessibilityLabel("Running")
        case .failed:
            AidenStatusChip("Failed", tone: .danger)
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
        AidenScheduledTaskRow(name: "Morning brief", detail: "Next: tomorrow 8:00 AM", status: .toggle(isOn: true), onOpen: {}, onToggle: { _ in })
        AidenScheduledTaskRow(name: "Back up notes", detail: "Running now", status: .running, onOpen: {}, onToggle: { _ in })
        AidenScheduledTaskRow(name: "Inbox triage", detail: "Last run failed 2h ago", status: .failed, onOpen: {}, onToggle: { _ in })
        AidenScheduledTaskRow(name: "Weekly report", detail: "Off", status: .toggle(isOn: false), onOpen: {}, onToggle: { _ in })
    }
    .padding()
}
