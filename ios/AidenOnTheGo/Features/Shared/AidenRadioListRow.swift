import SwiftUI

/// One choice in a single-choice list inside an `AidenGroupedCard`: the
/// computer a Bot runs on, the Usage computer, a workspace to start in. The
/// chosen row takes a soft fill and a checkmark; no row ever gets a border.
/// An optional status dot says whether that choice is reachable right now.
struct AidenRadioListRow: View {
    var icon: String?
    /// A computer's pixel art in place of `icon`.
    var machine: AidenMachineLook?
    let title: LocalizedStringKey
    var subtitle: LocalizedStringKey?
    /// A small dot before the subtitle: online (success), asleep (warning), off (neutral).
    var statusTone: AidenStatusTone?
    let isSelected: Bool
    var isEnabled = true
    let action: () -> Void

    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenUIFontSize) private var uiFontSize
    @ScaledMetric(relativeTo: .body) private var iconPercent: CGFloat = 100

    init(
        icon: String? = nil,
        machine: AidenMachineLook? = nil,
        title: LocalizedStringKey,
        subtitle: LocalizedStringKey? = nil,
        statusTone: AidenStatusTone? = nil,
        isSelected: Bool,
        isEnabled: Bool = true,
        action: @escaping () -> Void
    ) {
        self.icon = icon
        self.machine = machine
        self.title = title
        self.subtitle = subtitle
        self.statusTone = statusTone
        self.isSelected = isSelected
        self.isEnabled = isEnabled
        self.action = action
    }

    var body: some View {
        let column = AidenSettingsTokens.iconColumnWidth(uiFontSize: uiFontSize, percent: iconPercent)
        Button(action: action) {
            HStack(spacing: AidenSpacing.m) {
                if let machine {
                    AidenMachineChipImage(
                        kind: machine.kind,
                        finish: machine.finish,
                        size: column
                    )
                    .frame(width: column)
                } else if let icon {
                    Image(systemName: icon)
                        .aidenType(.rowTitle)
                        .foregroundStyle(palette.secondary)
                        .frame(width: column)
                        .accessibilityHidden(true)
                }
                VStack(alignment: .leading, spacing: 2) {
                    Text(title)
                        .aidenType(.rowTitle)
                        .foregroundStyle(isEnabled ? palette.foreground : palette.secondary)
                    if subtitle != nil || statusTone != nil {
                        HStack(spacing: AidenSpacing.xs) {
                            if let statusTone {
                                Circle()
                                    .fill(
                                        Color(
                                            aidenHex: statusTone == .neutral
                                                ? palette.secondaryHex : statusTone.fillHex(palette))
                                    )
                                    .frame(width: 7, height: 7)
                                    .accessibilityHidden(true)
                            }
                            if let subtitle {
                                Text(subtitle)
                                    .aidenType(.footnote)
                                    .foregroundStyle(palette.secondary)
                            }
                        }
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                Image(systemName: "checkmark")
                    .aidenType(.rowTitle)
                    .fontWeight(.semibold)
                    .foregroundStyle(palette.accent)
                    .opacity(isSelected ? 1 : 0)
                    .accessibilityHidden(true)
            }
            .padding(.horizontal, AidenSettingsTokens.rowHPadding)
            .padding(.vertical, AidenSettingsTokens.rowVPadding)
            .frame(minHeight: AidenSettingsTokens.rowMinHeight)
            .background(isSelected ? palette.foreground.opacity(0.05) : Color.clear)
            .contentShape(Rectangle())
        }
        .buttonStyle(AidenSettingsRowButtonStyle())
        .disabled(!isEnabled)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(isSelected ? .isSelected : [])
        .aidenSeparatorInset(
            AidenSettingsTokens.separatorInset(iconColumn: icon == nil && machine == nil ? nil : column))
    }
}

#Preview("Radio list") {
    @Previewable @State var chosen = "studio"
    AidenGroupedCard(footer: "Relay runs its chats and routines here.") {
        AidenRadioListRow(
            machine: AidenMachineLook(kind: .imac, finish: .blue), title: "Studio Mac", subtitle: "Online",
            statusTone: .success, isSelected: chosen == "studio"
        ) { chosen = "studio" }
        AidenRadioListRow(
            machine: AidenMachineLook(kind: .macbook, finish: .indigo), title: "MacBook Air", subtitle: "Asleep",
            statusTone: .warning, isSelected: chosen == "laptop"
        ) { chosen = "laptop" }
        AidenRadioListRow(
            icon: "server.rack", title: "Home server", subtitle: "Off", statusTone: .neutral,
            isSelected: chosen == "server", isEnabled: false
        ) { chosen = "server" }
    }
    .padding()
}
