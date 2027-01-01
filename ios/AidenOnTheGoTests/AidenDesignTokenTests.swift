import SwiftUI
import XCTest
@testable import AidenOnTheGo

final class AidenDesignTokenTests: XCTestCase {
    private func allPalettes() -> [(name: String, palette: AidenPalette)] {
        AidenThemePresetID.allCases.flatMap { preset in
            [ColorScheme.light, .dark].map { scheme in
                ("\(preset)/\(scheme == .dark ? "dark" : "light")", AidenThemeCatalog.palette(preset: preset, scheme: scheme))
            }
        }
    }

    /// The row the detail beside a list shows stands out from the canvas, and
    /// from a raised surface (the dock's pill), in every theme.
    func testTheSelectedRowFillStandsOutOnTheCanvasAndOnARaisedSurface() {
        for (name, p) in allPalettes() {
            let opacity = AidenListRowBackground.selectedFillOpacity(p)
            for ground in [p.raisedHex, p.canvasHex] {
                let selected = Color.mixHex(ground, p.foregroundHex, fraction: opacity)
                XCTAssertGreaterThanOrEqual(
                    Color.contrastRatio(selected, ground), 1.2,
                    "\(name): selected \(selected) on \(ground)"
                )
            }
        }
    }

    /// A switch that is on shows it: the white thumb stands out from the
    /// on-track, and the track stands out from every ground a switch sits on
    /// (the palette's canvas and raised rows, and a system grouped form's page
    /// and cells, which some settings screens keep).
    func testASwitchOnTrackShowsItsThumbAndStandsOutFromItsGround() {
        for (name, p) in allPalettes() {
            let track = p.switchOnTrackHex
            XCTAssertGreaterThanOrEqual(Color.contrastRatio(track, "#FFFFFF"), 1.5, "\(name): thumb on \(track)")
            let isDark = Color.relativeLuminance(p.canvasHex) <= 0.5
            let systemGrounds = isDark ? ["#000000", "#1C1C1E"] : ["#F2F2F7", "#FFFFFF"]
            for ground in [p.canvasHex, p.raisedHex] + systemGrounds {
                XCTAssertGreaterThanOrEqual(Color.contrastRatio(track, ground), 3, "\(name): \(track) on \(ground)")
            }
        }
    }

    /// Section headings and their counts are small text in
    /// `secondary`, on the canvas in both widths, and secondary text also sits on
    /// raised rows. Weight doesn't change contrast, so the colour has to pass.
    func testSecondaryTextMeetsFourPointFiveToOneOnTheListGrounds() {
        for (name, p) in allPalettes() {
            for ground in [p.canvasHex, p.raisedHex] {
                XCTAssertGreaterThanOrEqual(
                    p.contrastRatio(foregroundHex: p.secondaryHex, backgroundHex: ground),
                    4.5,
                    "\(name): \(p.secondaryHex) on \(ground)"
                )
            }
        }
    }

    /// The accent is text too: the machine pill's count, toolbar glyphs, the
    /// Catch Up icon, unread dots. It reads on every ground a list puts it on.
    func testAccentMeetsFourPointFiveToOneOnCanvasSidebarAndRaised() {
        for (name, p) in allPalettes() {
            for ground in [p.canvasHex, p.sidebarHex, p.raisedHex] {
                XCTAssertGreaterThanOrEqual(
                    p.contrastRatio(foregroundHex: p.accentHex, backgroundHex: ground),
                    4.5,
                    "\(name): accent \(p.accentHex) on \(ground)"
                )
            }
        }
    }

    /// A prominent button's label on its solid fill, near-black and near-white
    /// accents included.
    func testSolidFillContentMeetsFourPointFiveToOneOnItsFill() {
        for (name, p) in allPalettes() {
            for tone in [AidenSolidFillTone.accent, .danger] {
                let fill = p.solidFill(tone)
                XCTAssertGreaterThanOrEqual(
                    p.contrastRatio(foregroundHex: fill.contentHex, backgroundHex: fill.fillHex),
                    4.5,
                    "\(name) \(tone): \(fill.contentHex) on \(fill.fillHex)"
                )
                XCTAssertNotEqual(fill.pressedHex, fill.fillHex, "\(name) \(tone): a press shows no change")
            }
        }
    }

    /// The default theme's accent is ink, not a hue: dark on light, light on
    /// dark, and its channels within a few steps of one another. Status
    /// colours keep their hue.
    func testTheDefaultAccentIsMutedInkThatFollowsTheScheme() {
        func channels(_ hex: String) -> [Int] {
            let digits = Array(hex.dropFirst())
            return stride(from: 0, to: 6, by: 2).map { Int(String(digits[$0..<$0 + 2]), radix: 16)! }
        }
        for scheme in [ColorScheme.light, .dark] {
            let p = AidenThemeCatalog.palette(preset: .aiden, scheme: scheme)
            let accent = channels(p.accentHex)
            XCTAssertLessThanOrEqual(accent.max()! - accent.min()!, 12, "\(scheme): \(p.accentHex) has a hue")
            let canvasIsLight = Color.relativeLuminance(p.canvasHex) > 0.5
            XCTAssertEqual(Color.relativeLuminance(p.accentHex) < 0.2, canvasIsLight, "\(scheme): \(p.accentHex) on \(p.canvasHex)")
            for status in [p.successHex, p.warningHex, p.dangerHex] {
                let c = channels(status)
                XCTAssertGreaterThan(c.max()! - c.min()!, 60, "\(scheme): \(status) lost its hue")
            }
        }
    }

    func testStatusTextMeetsFourPointFiveToOneInEveryTheme() {
        for preset in AidenThemePresetID.allCases { for scheme in [ColorScheme.light, .dark] {
            let p = AidenThemeCatalog.palette(preset: preset, scheme: scheme)
            for hex in [p.successTextHex, p.warningTextHex, p.dangerTextHex, p.activityTextHex] {
                for ground in [p.canvasHex, p.raisedHex] {
                    XCTAssertGreaterThanOrEqual(
                        p.contrastRatio(foregroundHex: hex, backgroundHex: ground),
                        4.5,
                        "\(preset) \(scheme): \(hex) on \(ground)"
                    )
                }
            }
        } }
    }

    /// A destructive button is danger text on the neutral soft fill, over any
    /// ground a page has. Its words hold 4.5:1 there, as a soft button's do.
    func testButtonTextReadsOnTheSoftFillInEveryTheme() {
        for (name, p) in allPalettes() {
            for ground in [p.canvasHex, p.raisedHex, AidenSettingsTokens.pageBackgroundHex(p)] {
                let fill = p.softFillHex(over: ground)
                XCTAssertGreaterThanOrEqual(Color.contrastRatio(fill, ground), 1.1, "\(name): no button on \(ground)")
                for text in [p.dangerTextHex, p.foregroundHex] {
                    XCTAssertGreaterThanOrEqual(Color.contrastRatio(text, fill), 4.5, "\(name): \(text) on \(fill)")
                }
            }
        }
    }

    /// A slider's groove shows on the page, whichever tone the page takes in
    /// that theme, and the accent fill along it stands well off the groove.
    func testTheTrackShowsOnThePageAndUnderItsFill() {
        for (name, p) in allPalettes() {
            let track = AidenSettingsTokens.trackHex(p)
            for ground in [p.canvasHex, AidenSettingsTokens.pageBackgroundHex(p)] {
                XCTAssertGreaterThanOrEqual(Color.contrastRatio(track, ground), 1.1, "\(name): \(track) on \(ground)")
                for increased in [false, true] {
                    let segments = AidenSegmentColors(p, increasedContrast: increased)
                    XCTAssertGreaterThanOrEqual(Color.contrastRatio(segments.trackHex, ground), 1.1, "\(name): segments on \(ground)")
                }
            }
            XCTAssertGreaterThanOrEqual(Color.contrastRatio(p.accentHex, track), 3, name)
        }
    }

    /// White words over the camera hold 4.5:1 on the scrim whatever it is
    /// pointed at; a blank white page is the worst case.
    func testWhiteTextReadsOnTheCameraScrimOverAWhitePage() {
        let ground = Color.mixHex("#FFFFFF", "#000000", fraction: AidenPalette.cameraScrimOpacity)
        XCTAssertGreaterThanOrEqual(Color.contrastRatio("#FFFFFF", ground), 4.5)
    }

    /// Status text that sits on a 12% tint of its own colour, over the canvas
    /// or a raised row, holds 4.5:1 there too.
    func testStatusTextMeetsFourPointFiveToOneOnItsOwnSoftTint() {
        for (name, p) in allPalettes() {
            for (fill, text) in [(p.warningHex, p.warningTextHex), (p.dangerHex, p.dangerTextHex)] {
                for ground in [p.canvasHex, p.raisedHex] {
                    let tint = Color.mixHex(ground, fill, fraction: AidenPalette.statusChipFillOpacity)
                    XCTAssertGreaterThanOrEqual(
                        p.contrastRatio(foregroundHex: text, backgroundHex: tint),
                        4.5,
                        "\(name): \(text) on its tint over \(ground)"
                    )
                }
            }
        }
    }

    func testStatusTextKeepsAStatusHexThatAlreadyPasses() {
        for (name, p) in allPalettes() {
            let pairs = [
                (p.successHex, p.successTextHex),
                (p.warningHex, p.warningTextHex),
                (p.dangerHex, p.dangerTextHex),
                (p.activityHex, p.activityTextHex),
            ]
            for (fill, text) in pairs {
                let passes = AidenPalette.statusTextGrounds(fill, canvasHex: p.canvasHex, sidebarHex: p.sidebarHex, raisedHex: p.raisedHex).allSatisfy {
                    p.contrastRatio(foregroundHex: fill, backgroundHex: $0) >= 4.5
                }
                if passes {
                    XCTAssertEqual(text, fill, "\(name): a passing status hex must not move")
                }
            }
        }
    }

    func testStatusTextMovesAwayFromTheGroundNotTowardIt() {
        for (name, p) in allPalettes() {
            let pairs = [
                (p.successHex, p.successTextHex),
                (p.warningHex, p.warningTextHex),
                (p.dangerHex, p.dangerTextHex),
                (p.activityHex, p.activityTextHex),
            ]
            for (fill, text) in pairs {
                for ground in [p.canvasHex, p.raisedHex] {
                    XCTAssertGreaterThanOrEqual(
                        p.contrastRatio(foregroundHex: text, backgroundHex: ground),
                        p.contrastRatio(foregroundHex: fill, backgroundHex: ground),
                        "\(name): \(text) reads worse than the fill hex \(fill) on \(ground)"
                    )
                }
            }
        }
    }

    func testStatusFillHexesAreLeftAlone() {
        let light = AidenThemeCatalog.palette(preset: .aiden, scheme: .light)
        XCTAssertEqual(light.successHex, "#30D158")
        XCTAssertEqual(light.warningHex, "#FF9F0A")
        XCTAssertEqual(light.dangerHex, "#FF453A")
        XCTAssertNotEqual(light.warningTextHex, light.warningHex, "light warning needs darkening for text")
    }

    func testStatusTextIsResolvedWhenThePaletteIsMadeNotOnEachRead() {
        // A contrast setting makes a new palette, as the app does for every scene.
        let palette = AidenThemeCatalog.palette(preset: .aiden, scheme: .light).applyingContrast(80, baseline: 45)
        let before = AidenPalette.statusTextResolutionCount
        for _ in 0..<50 {
            _ = palette.successTextHex
            _ = palette.warningText
            _ = palette.dangerTextHex
            _ = palette.activityText
        }
        XCTAssertEqual(AidenPalette.statusTextResolutionCount, before, "Rows read colours the palette already holds")
        for ground in [palette.canvasHex, palette.raisedHex] {
            XCTAssertGreaterThanOrEqual(palette.contrastRatio(foregroundHex: palette.warningTextHex, backgroundHex: ground), 4.5)
        }
    }

    func testContrastRatioMatchesWCAGReferenceValues() {
        let p = AidenThemeCatalog.palette(preset: .aiden, scheme: .light)
        XCTAssertEqual(p.contrastRatio(foregroundHex: "#000000", backgroundHex: "#FFFFFF"), 21, accuracy: 0.001)
        XCTAssertEqual(p.contrastRatio(foregroundHex: "#FFFFFF", backgroundHex: "#000000"), 21, accuracy: 0.001)
        XCTAssertEqual(p.contrastRatio(foregroundHex: "#777777", backgroundHex: "#777777"), 1, accuracy: 0.001)
    }
}
