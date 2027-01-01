import SwiftUI
import XCTest
@testable import AidenOnTheGo

/// Settings' row values and Appearance's theme choice.
@MainActor
final class AidenSettingsAppearanceTests: XCTestCase {
    private func stop(_ id: String, _ label: String) -> AidenAgentSliderStop {
        AidenAgentSliderStop(id: id, label: label, providerId: "p", modelId: "m", availability: .ready)
    }

    private func catalog(slider: AidenAgentSlider?, unreadable: Bool = false) -> AidenModelCatalog {
        AidenModelCatalog(providers: [], defaults: [:], agentSlider: slider, agentSliderUnreadable: unreadable)
    }

    // MARK: Computers

    func testComputersCountsOnlyConnectedUnrevokedComputersAsOnline() {
        XCTAssertEqual(AidenSettingsSummary.machinesValue([]), "None paired")
        XCTAssertEqual(
            AidenSettingsSummary.machinesValue([
                (isRevoked: false, isConnected: true),
                (isRevoked: false, isConnected: true),
            ]),
            "2 of 2 online"
        )
        // A revoked computer that still holds a connection is paired, not online.
        XCTAssertEqual(
            AidenSettingsSummary.machinesValue([
                (isRevoked: true, isConnected: true),
                (isRevoked: false, isConnected: false),
                (isRevoked: false, isConnected: true),
            ]),
            "1 of 3 online"
        )
    }

    // MARK: Disclosures

    /// Where voice audio goes is on the page, and it follows the mode.
    func testTheVoiceNoteSaysWhereVoiceAudioGoes() {
        let onDevice = AidenSettingsSummary.voiceFooter(.onDevice)
        let computer = AidenSettingsSummary.voiceFooter(.pairedMac)
        XCTAssertTrue(onDevice.contains("stays on this iPhone"))
        XCTAssertFalse(onDevice.contains("paired computer"))
        XCTAssertTrue(computer.contains("goes to your paired computer"))
        XCTAssertTrue(computer.contains("isn't kept"))
    }

    /// Until it's ready the note says how to turn it on; either way it says
    /// the audio is kept only for this session.
    func testReadAloudFooterKeepsTheRetentionNote() {
        let notReady = AidenSettingsSummary.readAloudFooter(ready: false)
        let ready = AidenSettingsSummary.readAloudFooter(ready: true)
        XCTAssertTrue(notReady.contains(AidenReadAloudStatus.setupGuidance))
        XCTAssertFalse(ready.contains("Turn on Read Aloud"))
        XCTAssertTrue(ready.contains("Google"), "What the computer sends where stays visible once it's ready")
        for footer in [notReady, ready] {
            XCTAssertTrue(footer.contains("only for this session"))
        }
    }

    /// A computer that hasn't answered, or couldn't be asked, isn't one that
    /// has to be set up.
    func testReadAloudSaysNotSetUpOnlyOnceTheComputerHasSaidSo() {
        XCTAssertNil(AidenSettingsSummary.readAloudValue(ready: nil, failed: false))
        XCTAssertEqual(AidenSettingsSummary.readAloudValue(ready: nil, failed: true), "Unavailable")
        XCTAssertEqual(AidenSettingsSummary.readAloudValue(ready: true, failed: true), "Unavailable")
        XCTAssertEqual(AidenSettingsSummary.readAloudValue(ready: false, failed: false), "Not set up")
        XCTAssertEqual(AidenSettingsSummary.readAloudValue(ready: true, failed: false), "Ready")
    }

    // MARK: Agent Slider

    func testAgentSliderRowNamesTheHomeStop() {
        let slider = AidenAgentSlider(stops: [stop("a", "Quick"), stop("b", "Balanced"), stop("c", "Deep")], homeStopId: "c")
        XCTAssertEqual(AidenSettingsSummary.agentSliderValue(catalog: catalog(slider: slider), failed: false), .home("Deep"))
        XCTAssertEqual(AidenSettingsSummary.agentSliderValue(catalog: catalog(slider: slider), failed: false).text, "Deep")
    }

    /// A home id that names no stop reads as the middle stop, as the composer rests there.
    func testAgentSliderRowFallsBackToTheMiddleStop() {
        let slider = AidenAgentSlider(
            stops: [stop("a", "Quick"), stop("b", "Balanced"), stop("c", "Deep"), stop("d", "Max"), stop("e", "Ultra")],
            homeStopId: "gone"
        )
        XCTAssertEqual(AidenSettingsSummary.agentSliderValue(catalog: catalog(slider: slider), failed: false), .home("Deep"))
    }

    func testAgentSliderRowSaysWhyThereIsNoHomeStop() {
        XCTAssertEqual(AidenSettingsSummary.agentSliderValue(catalog: nil, failed: false), .loading)
        XCTAssertNil(AidenAgentSliderRowValue.loading.text, "A loading row shows a skeleton, not words")
        XCTAssertEqual(AidenSettingsSummary.agentSliderValue(catalog: nil, failed: true), .unavailable)
        XCTAssertEqual(AidenSettingsSummary.agentSliderValue(catalog: catalog(slider: nil), failed: false), .notSetUp)
        XCTAssertEqual(
            AidenSettingsSummary.agentSliderValue(catalog: catalog(slider: nil, unreadable: true), failed: false),
            .unreadable
        )
        XCTAssertEqual(
            AidenSettingsSummary.agentSliderValue(catalog: catalog(slider: AidenAgentSlider(stops: [], homeStopId: "a")), failed: false),
            .notSetUp
        )
    }

    // MARK: Voice input and Version

    func testVoiceInputValueNamesWhereSpeechIsHeard() {
        XCTAssertEqual(AidenSettingsSummary.voiceInputValue(.onDevice), "On device")
        XCTAssertEqual(AidenSettingsSummary.voiceInputValue(.pairedMac), "Your computer")
    }

    func testVersionShowsTheBuildBesideTheVersionOnlyWhenItDiffers() {
        XCTAssertEqual(
            AidenSettingsSummary.versionValue(info: ["CFBundleShortVersionString": "1.4", "CFBundleVersion": "47"]),
            "1.4 (47)"
        )
        XCTAssertEqual(
            AidenSettingsSummary.versionValue(info: ["CFBundleShortVersionString": "1.4", "CFBundleVersion": "1.4"]),
            "1.4"
        )
        XCTAssertEqual(AidenSettingsSummary.versionValue(info: ["CFBundleShortVersionString": "1.4", "CFBundleVersion": ""]), "1.4")
        XCTAssertEqual(AidenSettingsSummary.versionValue(info: ["CFBundleVersion": "47"]), "47")
        XCTAssertNil(AidenSettingsSummary.versionValue(info: [:]))
        XCTAssertNil(AidenSettingsSummary.versionValue(info: nil))
    }

    // MARK: Themes

    /// A theme picked on this page applies to both looks, so it reads as chosen;
    /// a light and dark pair set elsewhere chooses no single theme.
    func testAPickedThemeIsTheChosenOneInBothLooks() throws {
        let suiteName = "AidenSettingsAppearanceTests.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suiteName))
        defer { defaults.removePersistentDomain(forName: suiteName) }

        let store = AidenAppearanceStore(defaults: defaults)
        store.lightPreset = .berry
        store.darkPreset = .moss
        XCTAssertNil(AidenThemeSwatchLook.chosenTheme(light: store.lightPreset, dark: store.darkPreset))

        store.selectTheme(.midnight)
        XCTAssertEqual(AidenThemeSwatchLook.chosenTheme(light: store.lightPreset, dark: store.darkPreset), .midnight)
    }

    /// Light and Dark draw every swatch's dot in the look they force, whatever the
    /// phone is set to; System follows the phone.
    func testSwatchDotsFollowTheModeForEveryTheme() {
        func luminance(_ hex: String) -> Double {
            Color.contrastRatio(hex, "#000000") - 1
        }
        for preset in AidenThemePresetID.allCases {
            for phone in [ColorScheme.light, .dark] {
                let light = AidenThemeSwatchLook.look(preset: preset, mode: .light, systemScheme: phone)
                let dark = AidenThemeSwatchLook.look(preset: preset, mode: .dark, systemScheme: phone)
                XCTAssertGreaterThan(luminance(light.dotHex), luminance(dark.dotHex), "\(preset) Light isn't lighter than Dark")
                XCTAssertEqual(
                    AidenThemeSwatchLook.look(preset: preset, mode: .system, systemScheme: phone),
                    phone == .dark ? dark : light,
                    "\(preset) System didn't follow a \(phone) phone"
                )
            }
        }
    }
}
