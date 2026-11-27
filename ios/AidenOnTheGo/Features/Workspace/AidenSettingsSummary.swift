import Foundation
import SwiftUI

/// What the Agent Slider row in Settings says beside its title.
enum AidenAgentSliderRowValue: Equatable, Sendable {
    /// The computer hasn't answered yet: the row shows a skeleton bar.
    case loading
    /// The home stop's name ("Balanced").
    case home(String)
    case notSetUp
    /// The computer's slider is newer than this build can read.
    case unreadable
    /// The computer couldn't be asked.
    case unavailable

    /// The words in the value column, or nil while loading.
    var text: String? {
        switch self {
        case .loading: nil
        case .home(let name): name
        case .notSetUp: String(localized: "Not set up")
        case .unreadable: String(localized: "Update Aiden")
        case .unavailable: String(localized: "Unavailable")
        }
    }
}

/// The values Settings shows beside its rows, worked out from what the app
/// already holds. Nothing here writes or asks a computer anything.
enum AidenSettingsSummary {
    /// "2 of 3 online": a revoked computer still counts as paired, never as online.
    nonisolated static func machinesValue(_ computers: [(isRevoked: Bool, isConnected: Bool)]) -> String {
        guard !computers.isEmpty else { return String(localized: "None paired") }
        let online = computers.filter { !$0.isRevoked && $0.isConnected }.count
        return String(localized: "\(online) of \(computers.count) online")
    }

    /// The Agent Slider row's value: the home stop's name once the catalog
    /// arrives. A home id that names no stop falls back to the middle stop,
    /// as the composer does.
    nonisolated static func agentSliderValue(catalog: AidenModelCatalog?, failed: Bool) -> AidenAgentSliderRowValue {
        guard let catalog else { return failed ? .unavailable : .loading }
        guard let slider = catalog.agentSlider else {
            return catalog.agentSliderUnreadable ? .unreadable : .notSetUp
        }
        guard !slider.stops.isEmpty else { return .notSetUp }
        let home = AidenAgentSliderResolver.homeStopIndex(slider)
        return .home(slider.stops[min(max(home, 0), slider.stops.count - 1)].label)
    }

    /// The Voice input row's short value.
    nonisolated static func voiceInputValue(_ mode: AidenVoiceInputMode) -> String {
        switch mode {
        case .onDevice: String(localized: "On device")
        case .pairedMac: String(localized: "Your computer")
        }
    }

    /// "1.4 (47)" from a bundle's info dictionary; the short version alone
    /// when there's no build number, and nil when there's neither.
    nonisolated static func versionValue(info: [String: Any]?) -> String? {
        let short = (info?["CFBundleShortVersionString"] as? String).flatMap { $0.isEmpty ? nil : $0 }
        let build = (info?["CFBundleVersion"] as? String).flatMap { $0.isEmpty ? nil : $0 }
        switch (short, build) {
        case let (short?, build?): return short == build ? short : "\(short) (\(build))"
        case let (short?, nil): return short
        case let (nil, build?): return build
        case (nil, nil): return nil
        }
    }
}

/// Appearance's Lock Screen excerpts switch, which is Notifications' "Show
/// reply text on Lock Screen". Both read and write the one stored record, so
/// either page shows the other's change, and the Live Activity reads the same.
enum AidenLockScreenExcerpts {
    nonisolated static func isOn(in stored: Data) -> Bool {
        decoded(stored).replyTextOnLockScreen
    }

    /// The stored record with only this switch changed. Unreadable data
    /// starts from the defaults, as `AidenNotificationPreferences.load` does.
    nonisolated static func setting(_ isOn: Bool, in stored: Data) -> Data {
        var preferences = decoded(stored)
        preferences.replyTextOnLockScreen = isOn
        return (try? JSONEncoder().encode(preferences)) ?? stored
    }

    private nonisolated static func decoded(_ stored: Data) -> AidenNotificationPreferences {
        (try? JSONDecoder().decode(AidenNotificationPreferences.self, from: stored)) ?? AidenNotificationPreferences()
    }
}

/// How Appearance draws a theme's swatch: the disc is the theme's accent,
/// and the dot inside is its canvas in the look the mode picks right now, so
/// every swatch turns light or dark with System, Light and Dark.
struct AidenThemeSwatchLook: Equatable, Sendable {
    let discHex: String
    let dotHex: String

    nonisolated static func look(
        preset: AidenThemePresetID,
        mode: AidenAppearanceMode,
        systemScheme: ColorScheme
    ) -> AidenThemeSwatchLook {
        let preview = AidenThemeCatalog.tilePreview(preset: preset, mode: mode, systemScheme: systemScheme)
        return AidenThemeSwatchLook(discHex: preview.accentHex, dotHex: preview.canvasHex)
    }

    /// The theme both looks share, or nil when light and dark differ (a
    /// choice made on the computer and synced, say).
    nonisolated static func chosenTheme(light: AidenThemePresetID, dark: AidenThemePresetID) -> AidenThemePresetID? {
        light == dark ? light : nil
    }
}
