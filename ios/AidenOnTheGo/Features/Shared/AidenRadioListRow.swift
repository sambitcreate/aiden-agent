import SwiftUI

/// One choice in a single-choice list inside an `AidenGroupedCard`: the
/// computer a Bot runs on, the Usage computer, a workspace to start in. The
/// chosen row has a checkmark and nothing else. The subtitle says whether that
/// choice is reachable right now ("Asleep").
struct AidenRadioListRow: View {
    var icon: String?
    /// A computer's pixel art in place of `icon`.
    var machine: AidenMachineLook?
    let title: LocalizedStringKey
    var subtitle: LocalizedStringKey?
    let isSelected: Bool
    var isEnabled = true
    let action: () -> Void

    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenUIFontSize) private var uiFontSize
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?
    @ScaledMetric(relativeTo: .body) private var iconPercent: CGFloat = 100

    init(
        icon: String? = nil,
        machine: AidenMachineLook? = nil,
        title: LocalizedStringKey,
        subtitle: LocalizedStringKey? = nil,
        isSelected: Bool,
        isEnabled: Bool = true,
        action: @escaping () -> Void
    ) {
        self.icon = icon
        self.machine = machine
        self.title = title
        self.subtitle = subtitle
        self.isSelected = isSelected
        self.isEnabled = isEnabled
        self.action = action
    }

    var body: some View {
        let column = AidenSettingsTokens.iconColumnWidth(uiFontSize: uiFontSize, percent: iconPercent)
        Button {
            if !isSelected { haptics?.play(.selection) }
            action()
        } label: {
            HStack(spacing: AidenSpacing.m) {
                if !AidenSettingsTokens.showsRowIcon(at: dynamicTypeSize) {
                    EmptyView()
                } else if let machine {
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
                    if let subtitle {
                        Text(subtitle)
                            .aidenType(.footnote)
                            .foregroundStyle(palette.secondary)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                Image(systemName: "checkmark")
                    .aidenType(.rowTitle)
                    .fontWeight(.semibold)
                    .foregroundStyle(palette.accent)
                    .opacity(isSelected ? 1 : 0)
                    .aidenAnimation(.fade, value: isSelected)
                    .accessibilityHidden(true)
            }
            .padding(.horizontal, AidenSettingsTokens.rowHPadding)
            .padding(.vertical, AidenSettingsTokens.rowVPadding)
            .frame(minHeight: AidenSettingsTokens.rowMinHeight)
            .contentShape(Rectangle())
        }
        .buttonStyle(AidenSettingsRowButtonStyle())
        .disabled(!isEnabled)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(isSelected ? .isSelected : [])
        .aidenSeparatorInset(hasIcon: icon != nil || machine != nil)
    }
}

#Preview("Radio list") {
    @Previewable @State var chosen = "studio"
    AidenGroupedCard(footer: "Relay runs its chats and routines here.") {
        AidenRadioListRow(machine: AidenMachineLook(kind: .imac, finish: .blue), title: "Studio Mac", subtitle: "Online", isSelected: chosen == "studio") { chosen = "studio" }
        AidenRadioListRow(machine: AidenMachineLook(kind: .macbook, finish: .indigo), title: "MacBook Air", subtitle: "Asleep", isSelected: chosen == "laptop") { chosen = "laptop" }
        AidenRadioListRow(icon: "server.rack", title: "Home server", subtitle: "Off", isSelected: chosen == "server", isEnabled: false) { chosen = "server" }
    }
    .padding()
}
