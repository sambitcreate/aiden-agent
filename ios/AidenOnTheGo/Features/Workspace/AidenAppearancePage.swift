import SwiftUI

/// Settings → Appearance: the mode, the ten themes, how Home looks and what
/// chats show. Every choice applies at once.
struct AidenAppearancePage: View {
    let coordinator: AidenRemoteCoordinator
    @Bindable var appearance: AidenAppearanceStore

    var body: some View {
        AidenLargeTitlePage("Appearance") {
            AidenPillSegmentedControl(
                selection: $appearance.mode,
                options: AidenAppearanceMode.allCases,
                accessibilityLabel: "Mode",
                label: { LocalizedStringKey($0.title) }
            )
            .accessibilityIdentifier("settings.appearance.mode")
            AidenThemeGrid(appearance: appearance)
            AidenHomeAppearanceSection(appearance: appearance)
            AidenChatAppearanceSection(
                offersBotUX: coordinator.installationStore.activeInstallation?.offersBotUX == true
            )
        }
    }
}

/// The ten themes as labelled swatches, up to five to a row and no more than
/// leaves the longest name whole, so every name is one size. The disc is the theme's accent and the dot inside it its canvas in
/// the look the mode picks now, so Light turns every dot light and Dark every
/// dot dark. The chosen theme shows a check.
private struct AidenThemeGrid: View {
    @Bindable var appearance: AidenAppearanceStore
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.aidenPalette) private var palette
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?
    @State private var gridWidth: CGFloat = 340
    @State private var nameWidth: CGFloat = 80

    var body: some View {
        let columns = AidenThemeGridColumns.count(width: gridWidth, nameWidth: nameWidth)
        let chosen = AidenThemeSwatchLook.chosenTheme(light: appearance.lightPreset, dark: appearance.darkPreset)
        LazyVGrid(
            columns: Array(repeating: GridItem(.flexible(), spacing: AidenSpacing.xs, alignment: .top), count: columns),
            spacing: AidenSpacing.m
        ) {
            ForEach(AidenThemePresetID.allCases) { preset in
                tile(preset, isSelected: preset == chosen)
            }
        }
        .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { gridWidth = $0 }
        .background { widestName }
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Theme")
    }

    /// Every name in its chosen weight, drawn nowhere, to measure the longest.
    private var widestName: some View {
        ZStack {
            ForEach(AidenThemePresetID.allCases) { preset in
                Text(LocalizedStringKey(preset.title))
                    .aidenType(.statCaption)
                    .fontWeight(.semibold)
                    .lineLimit(1)
            }
        }
        .fixedSize()
        .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { nameWidth = $0 }
        .hidden()
        .accessibilityHidden(true)
    }

    private func tile(_ preset: AidenThemePresetID, isSelected: Bool) -> some View {
        Button {
            guard !isSelected else { return }
            haptics?.play(.selection)
            withAidenMotion(.choose, reduceMotion: reduceMotion) { appearance.selectTheme(preset) }
        } label: {
            VStack(spacing: AidenSpacing.xs) {
                AidenThemeSwatch(preset: preset, mode: appearance.mode, isSelected: isSelected)
                    .accessibilityHidden(true)
                Text(LocalizedStringKey(preset.title))
                    .aidenType(.statCaption)
                    .fontWeight(isSelected ? .semibold : .regular)
                    .foregroundStyle(isSelected ? palette.foreground : palette.secondary)
                    .lineLimit(1)
            }
            .frame(maxWidth: .infinity)
            .contentShape(Rectangle())
        }
        .buttonStyle(AidenPressStyle())
        .accessibilityLabel(Text(LocalizedStringKey(preset.title)))
        .accessibilityAddTraits(isSelected ? .isSelected : [])
        .accessibilityIdentifier("settings.appearance.theme.\(preset.rawValue)")
    }
}

enum AidenThemeGridColumns {
    static let most = 5

    /// How many columns fit `width` with the longest name whole in each.
    static func count(width: CGFloat, nameWidth: CGFloat) -> Int {
        let spacing = AidenSpacing.xs
        return min(most, max(1, Int((width + spacing) / (nameWidth + spacing))))
    }
}

/// One theme's swatch in the look the mode gives it now: System follows the
/// phone's scheme, Light and Dark force theirs.
struct AidenThemeSwatch: View {
    let preset: AidenThemePresetID
    let mode: AidenAppearanceMode
    var isSelected = false
    var size: CGFloat = 40
    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        let look = AidenThemeSwatchLook.look(preset: preset, mode: mode, systemScheme: colorScheme)
        AidenSwatch(
            fill: Color(aidenHex: look.discHex),
            ring: Color(aidenHex: look.dotHex),
            isSelected: isSelected,
            label: LocalizedStringKey(preset.title),
            size: size
        )
    }
}

/// Settings → Appearance → Home: what Home calls the person, and how strongly
/// its moving light shows. The name stays on this iPhone.
struct AidenHomeAppearanceSection: View {
    @Bindable var appearance: AidenAppearanceStore
    @Environment(\.aidenLowPowerMode) private var lowPowerMode

    var body: some View {
        AidenSettingsSection("Home", footer: "\(Self.footer(lowPowerMode: lowPowerMode))") {
            AidenHomeNameRow()
            AidenSettingsMenuRow(
                title: "Moving background",
                selection: $appearance.auroraLevel,
                options: AidenAuroraLevel.allCases,
                label: { $0.title }
            )
            .accessibilityIdentifier("settings.appearance.aurora")
            AidenSettingsRow(
                title: "Follow activity",
                accessory: .toggle($appearance.auroraFollowsActivity),
                disabledReason: appearance.auroraLevel == .off ? "Turn the moving background on first." : nil
            )
            .accessibilityIdentifier("settings.appearance.auroraFollowsActivity")
        }
    }

    static func footer(lowPowerMode: Bool) -> String {
        let name = "Home greets you by name. It stays on this iPhone."
        let light = "The background is a soft light that shows when work runs, finishes or needs you. Still with Reduce Motion, Reduce Transparency or VoiceOver."
        return "\(name) \(light) " + (lowPowerMode ? "Off now, while Low Power Mode is on." : "Off in Low Power Mode.")
    }
}

/// The name, edited where it reads. The field shows focus with its caret.
private struct AidenHomeNameRow: View {
    @AppStorage(AidenHomeName.defaultsKey) private var name = ""
    @Environment(\.aidenPalette) private var palette
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @FocusState private var isEditing: Bool

    var body: some View {
        let stacked = dynamicTypeSize.isAccessibilitySize
        let layout = stacked
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: AidenSpacing.xs))
            : AnyLayout(HStackLayout(spacing: AidenSpacing.m))
        layout {
            Text("Greet me as")
                .aidenType(.rowTitle)
                .foregroundStyle(palette.foreground)
                .fixedSize(horizontal: !stacked, vertical: true)
                .accessibilityHidden(true)
            TextField("Greet me as", text: $name, prompt: Text("No name").foregroundStyle(palette.secondary))
                .textContentType(.givenName)
                .submitLabel(.done)
                .aidenType(.rowValue)
                .foregroundStyle(isEditing ? palette.foreground : palette.secondary)
                .multilineTextAlignment(stacked ? .leading : .trailing)
                .focused($isEditing)
                .accessibilityIdentifier("settings.home.name")
        }
        .padding(.horizontal, AidenSettingsTokens.rowHPadding)
        .padding(.vertical, AidenSettingsTokens.rowVPadding)
        .frame(minHeight: AidenSettingsTokens.rowMinHeight)
        .contentShape(Rectangle())
        .onTapGesture { isEditing = true }
        .onChange(of: name) { _, value in
            if value.count > AidenHomeName.maximumLength {
                name = String(value.prefix(AidenHomeName.maximumLength))
            }
        }
    }
}

/// Settings → Appearance → Chats and Bots.
private struct AidenChatAppearanceSection: View {
    /// Revision 61: the computer offers the new cards, so this choice applies.
    let offersBotUX: Bool
    @Environment(AidenHapticCenter.self) private var haptics
    @AppStorage(AidenToolActivityPreference.defaultsKey) private var showToolActivity = false

    var body: some View {
        AidenSettingsSection("Chats and Bots", footer: offersBotUX ? "Off, a working Bot’s status reads Thinking." : nil) {
            if offersBotUX {
                AidenSettingsRow(title: "Show what a Bot is doing", accessory: .toggle($showToolActivity))
            }
            AidenSettingsRow(
                title: "Haptics",
                accessory: .toggle(Binding(get: { haptics.isEnabled }, set: { haptics.isEnabled = $0 })),
                disabledReason: haptics.supportsHaptics ? nil : "Not available on this device."
            )
        }
    }
}
