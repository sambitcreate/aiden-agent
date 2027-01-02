import SwiftUI

/// A scheduled task as a row of the Scheduled list: its name over when it
/// runs, and its switch. "Failed" or "Running" leads the line under the name,
/// so the switch is always there to pause the task. Tapping the name opens it;
/// the switch is its own control beside that button, never nested inside it.
/// The switch moves as soon as it's flipped: the caller saves in the
/// background and passes the wanted value back as `enabled`.
struct AidenScheduledTaskRow: View {
    struct Status: Equatable, Sendable {
        enum Word: Equatable, Sendable { case running, failed }

        var isOn: Bool
        var word: Word?

        /// The value the person just chose holds while it's being saved, and a
        /// run going on now says more than how the last one ended.
        static func resolve(_ task: AidenScheduledTask, enabled pending: Bool? = nil) -> Status {
            Status(
                isOn: pending ?? task.enabled,
                word: task.running ? .running : task.lastResult == .error ? .failed : nil
            )
        }

        var line: AidenRowStatus? {
            switch word {
            case .running: AidenRowStatus(String(localized: "Running"), tone: .working)
            case .failed: AidenRowStatus(String(localized: "Failed"), tone: .danger)
            case nil: nil
            }
        }
    }

    let name: String
    let detail: String?
    let status: Status
    /// False leaves the switch showing its value but not taking a flip, as
    /// offline or without write access. The name still opens the task.
    var canToggle = true
    let onOpen: () -> Void
    let onToggle: (Bool) -> Void

    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    var body: some View {
        // Accessibility sizes: the name takes the line, its switch goes under it.
        let stacked = dynamicTypeSize.isAccessibilitySize
        let layout = stacked
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: 0))
            : AnyLayout(HStackLayout(spacing: AidenSpacing.m))
        layout {
            Button(action: onOpen) {
                AidenTextRow(title: name, status: status.line, detail: detail)
            }
            .buttonStyle(AidenTextRowButtonStyle())
            Toggle(isOn: Binding(get: { status.isOn }, set: onToggle)) {
                Text(verbatim: name)
            }
            .labelsHidden()
            .aidenSwitchStyle()
            .disabled(!canToggle)
            .padding(.horizontal, stacked ? AidenSpacing.s : 0)
            .padding(.bottom, stacked ? AidenSpacing.m : 0)
            .padding(.trailing, stacked ? 0 : AidenSpacing.xs)
        }
        // The row's words start on the page margin; its pressed fill passes it.
        .padding(.leading, -AidenSpacing.xs)
        .aidenAnimation(.change, value: status.word)
    }
}

/// Rows on the page itself, with a hairline between each two.
struct AidenRuledRows<Content: View>: View {
    @ViewBuilder let content: () -> Content
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.displayScale) private var displayScale

    var body: some View {
        Group(subviews: content()) { rows in
            VStack(spacing: 0) {
                ForEach(rows) { row in
                    VStack(spacing: 0) {
                        row
                        if row.id != rows.last?.id {
                            Rectangle()
                                .fill(AidenSettingsTokens.separator(palette))
                                .frame(height: 1 / displayScale)
                                .padding(.horizontal, AidenSettingsTokens.captionHPadding)
                                .accessibilityHidden(true)
                        }
                    }
                    .transition(.aidenArrive(reduceMotion: reduceMotion))
                }
            }
        }
    }
}

/// A row on the page that opens something: words, an optional line under
/// them, and a chevron that gives way to a spinner while the thing is on its way.
struct AidenPageLinkRow: View {
    let title: String
    var detail: String?
    var isBusy = false
    let action: () -> Void

    @Environment(\.aidenPalette) private var palette
    @Environment(\.isEnabled) private var isEnabled

    var body: some View {
        Button(action: action) {
            HStack(spacing: AidenSpacing.m) {
                VStack(alignment: .leading, spacing: 2) {
                    Text(verbatim: title)
                        .aidenType(.rowTitle)
                        .foregroundStyle(isEnabled || isBusy ? palette.foreground : palette.secondary)
                    if let detail {
                        Text(verbatim: detail)
                            .aidenType(.footnote)
                            .foregroundStyle(palette.secondary)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
                .multilineTextAlignment(.leading)
                .frame(maxWidth: .infinity, alignment: .leading)
                ZStack {
                    Image(systemName: "chevron.right")
                        .aidenType(.footnote)
                        .fontWeight(.semibold)
                        .foregroundStyle(AidenSettingsTokens.chevron(palette))
                        .opacity(isBusy ? 0 : 1)
                    if isBusy { ProgressView().controlSize(.small) }
                }
                .aidenAnimation(.fade, value: isBusy)
                .accessibilityHidden(true)
            }
            .padding(.horizontal, AidenSpacing.s)
            .padding(.vertical, AidenSpacing.m)
            .frame(minHeight: AidenSettingsTokens.rowMinHeight)
            .contentShape(Rectangle())
        }
        .buttonStyle(AidenTextRowButtonStyle())
        .padding(.horizontal, -AidenSpacing.xs)
        .accessibilityElement(children: .combine)
    }
}

#Preview("Scheduled task rows") {
    AidenRuledRows {
        AidenScheduledTaskRow(name: "Morning briefing", detail: "Weekdays at 8:00 AM", status: .init(isOn: true), onOpen: {}, onToggle: { _ in })
        AidenScheduledTaskRow(name: "Triage crash reports", detail: "Every hour", status: .init(isOn: true, word: .running), onOpen: {}, onToggle: { _ in })
        AidenScheduledTaskRow(name: "Nightly test sweep", detail: "Every day at 2:00 AM", status: .init(isOn: false, word: .failed), onOpen: {}, onToggle: { _ in })
    }
    .padding()
}
