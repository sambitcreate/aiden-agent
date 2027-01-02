import SwiftUI

/// Settings → Appearance, pushed over Settings: the mode, the ten themes,
/// whether reply text shows on the Lock Screen, Home's ambient background and
/// the name Home greets you by. Every choice applies at once.
struct AidenAppearancePage: View {
    @Bindable var appearance: AidenAppearanceStore
    @AppStorage(AidenNotificationPreferences.defaultsKey) private var notificationPreferences = Data()

    var body: some View {
        AidenLargeTitlePage("Appearance") {
            AidenPillSegmentedControl(
                selection: $appearance.mode,
                options: AidenAppearanceMode.allCases,
                accessibilityLabel: "Mode",
                label: { LocalizedStringKey($0.title) }
            )
            .accessibilityIdentifier("settings.appearance.mode")

            AidenGroupedCard {
                AidenThemeGrid(appearance: appearance)
            }

            AidenGroupedCard(
                footer:
                    "Adds the end of a reply to the Live Activity on the Lock Screen. Off, it shows only how the run is going. The same switch as Notifications → Show reply text on Lock Screen."
            ) {
                AidenSettingsRow(
                    icon: "lock",
                    title: "Lock Screen excerpts",
                    accessory: .toggle(
                        Binding(
                            get: { AidenLockScreenExcerpts.isOn(in: notificationPreferences) },
                            set: {
                                notificationPreferences = AidenLockScreenExcerpts.setting(
                                    $0, in: notificationPreferences)
                            }
                        ))
                )
                .accessibilityIdentifier("settings.appearance.lockScreenExcerpts")
            }

            AidenAmbientBackgroundSection(appearance: appearance)
            AidenHomeNameSection()
        }
    }
}

/// The ten themes as labelled swatches, five to a row (fewer as the text
/// grows). The disc is the theme's accent and the dot inside it its canvas in
/// the look the mode picks now, so Light turns every dot light and Dark every
/// dot dark. The chosen theme shows a check.
private struct AidenThemeGrid: View {
    @Bindable var appearance: AidenAppearanceStore
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.aidenPalette) private var palette

    private var columns: Int {
        if dynamicTypeSize.isAccessibilitySize { return 2 }
        return dynamicTypeSize > .large ? 3 : 5
    }

    var body: some View {
        let chosen = AidenThemeSwatchLook.chosenTheme(light: appearance.lightPreset, dark: appearance.darkPreset)
        LazyVGrid(
            columns: Array(repeating: GridItem(.flexible(), spacing: AidenSpacing.xs, alignment: .top), count: columns),
            spacing: AidenSpacing.m
        ) {
            ForEach(AidenThemePresetID.allCases) { preset in
                tile(preset, isSelected: preset == chosen)
            }
        }
        .padding(.horizontal, AidenSpacing.m)
        .padding(.vertical, AidenSpacing.l)
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Theme")
    }

    private func tile(_ preset: AidenThemePresetID, isSelected: Bool) -> some View {
        Button {
            withAnimation(reduceMotion ? nil : .snappy(duration: 0.2)) {
                appearance.selectTheme(preset)
            }
        } label: {
            VStack(spacing: AidenSpacing.xs) {
                AidenThemeSwatch(preset: preset, mode: appearance.mode, isSelected: isSelected)
                    .accessibilityHidden(true)
                Text(LocalizedStringKey(preset.title))
                    .aidenType(.statCaption)
                    .fontWeight(isSelected ? .semibold : .regular)
                    .foregroundStyle(isSelected ? palette.foreground : palette.secondary)
                    .lineLimit(1)
                    .minimumScaleFactor(0.8)
            }
            .frame(maxWidth: .infinity)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel(Text(LocalizedStringKey(preset.title)))
        .accessibilityAddTraits(isSelected ? .isSelected : [])
        .accessibilityIdentifier("settings.appearance.theme.\(preset.rawValue)")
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

/// Settings → Appearance → Ambient background: how strongly Home's ambient
/// light shows, and whether it follows what the person's work is doing.
struct AidenAmbientBackgroundSection: View {
    @Bindable var appearance: AidenAppearanceStore
    @Environment(\.aidenLowPowerMode) private var lowPowerMode
    @Environment(\.aidenPalette) private var palette

    var body: some View {
        VStack(alignment: .leading, spacing: AidenSpacing.s) {
            AidenSectionCaption("Ambient background")
            AidenPillSegmentedControl(
                selection: $appearance.auroraLevel,
                options: AidenAuroraLevel.allCases,
                accessibilityLabel: "Ambient background",
                label: { LocalizedStringKey($0.title) }
            )
            .accessibilityIdentifier("settings.appearance.aurora")
            AidenGroupedCard {
                AidenSettingsRow(
                    title: "Follow activity",
                    accessory: .toggle($appearance.auroraFollowsActivity),
                    disabledReason: appearance.auroraLevel == .off ? "Turn the ambient background on first." : nil
                )
                .accessibilityIdentifier("settings.appearance.auroraFollowsActivity")
            }
            Text(Self.footer(lowPowerMode: lowPowerMode))
                .aidenType(.footnote)
                .foregroundStyle(palette.secondary)
                .padding(.horizontal, AidenSettingsTokens.rowHPadding)
        }
    }

    static func footer(lowPowerMode: Bool) -> String {
        let base =
            "A soft light behind Home that shows when work runs, finishes or needs you. Still with Reduce Motion, Reduce Transparency or VoiceOver."
        return base + (lowPowerMode ? " Off now, while Low Power Mode is on." : " Off in Low Power Mode.")
    }
}

/// Settings → Appearance → Home: what Home calls the person. Kept on this
/// device only. The field shows focus with its caret, never a ring.
struct AidenHomeNameSection: View {
    @AppStorage(AidenHomeName.defaultsKey) private var name = ""
    @Environment(\.aidenPalette) private var palette

    var body: some View {
        AidenSettingsSection(
            "Home",
            footer: "Home greets you by this name. It stays on this iPhone. Leave it empty for a plain greeting."
        ) {
            TextField("Your name", text: $name)
                .textContentType(.givenName)
                .submitLabel(.done)
                .aidenType(.rowTitle)
                .foregroundStyle(palette.foreground)
                .padding(.horizontal, AidenSettingsTokens.rowHPadding)
                .padding(.vertical, AidenSettingsTokens.rowVPadding)
                .frame(minHeight: AidenSettingsTokens.rowMinHeight)
                .onChange(of: name) { _, value in
                    if value.count > AidenHomeName.maximumLength {
                        name = String(value.prefix(AidenHomeName.maximumLength))
                    }
                }
                .accessibilityIdentifier("settings.home.name")
        }
    }
}
