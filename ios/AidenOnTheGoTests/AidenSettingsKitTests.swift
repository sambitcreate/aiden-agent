import SwiftUI
import XCTest
@testable import AidenOnTheGo

@MainActor
final class AidenSettingsKitTests: XCTestCase {
    private let palette = AidenThemeCatalog.palette(preset: .slate, scheme: .light)

    private var everyPalette: [(String, AidenPalette)] {
        AidenThemePresetID.allCases.flatMap { preset in
            [ColorScheme.light, .dark].map { ("\(preset)/\($0)", AidenThemeCatalog.palette(preset: preset, scheme: $0)) }
        }
    }

    private typealias Box = (minX: Int, maxX: Int, minY: Int, maxY: Int)

    /// The drawn image as rows of RGBA bytes.
    private struct Bitmap {
        let width: Int
        let height: Int
        let bytes: [UInt8]

        func rgb(_ x: Int, _ y: Int) -> [Int] {
            let i = (y * width + x) * 4
            return [Int(bytes[i]), Int(bytes[i + 1]), Int(bytes[i + 2])]
        }

        func matches(_ x: Int, _ y: Int, _ hex: String, tolerance: Int = 3) -> Bool {
            zip(rgb(x, y), Self.rgb(hex)).allSatisfy { abs($0 - $1) <= tolerance }
        }

        /// The bounds of the pixels that pass `test`, or nil if none do.
        func bounds(where test: (Int, Int) -> Bool) -> Box? {
            var box: Box?
            for y in 0..<height {
                for x in 0..<width where test(x, y) {
                    box = (min(box?.minX ?? x, x), max(box?.maxX ?? x, x), min(box?.minY ?? y, y), max(box?.maxY ?? y, y))
                }
            }
            return box
        }

        static func rgb(_ hex: String) -> [Int] {
            let value = Int(hex.dropFirst(), radix: 16) ?? 0
            return [(value >> 16) & 0xFF, (value >> 8) & 0xFF, value & 0xFF]
        }
    }

    private func draw<V: View>(_ view: V, palette: AidenPalette? = nil, scale: CGFloat = 1) throws -> Bitmap {
        let renderer = ImageRenderer(content: view
            .environment(\.aidenPalette, palette ?? self.palette)
            .environment(\.displayScale, scale))
        renderer.scale = scale
        let image = try XCTUnwrap(renderer.cgImage, "drew nothing")
        var bytes = [UInt8](repeating: 0, count: image.width * image.height * 4)
        let context = try XCTUnwrap(CGContext(
            data: &bytes, width: image.width, height: image.height, bitsPerComponent: 8,
            bytesPerRow: image.width * 4, space: CGColorSpace(name: CGColorSpace.sRGB)!,
            bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
        ))
        context.draw(image, in: CGRect(x: 0, y: 0, width: image.width, height: image.height))
        return Bitmap(width: image.width, height: image.height, bytes: bytes)
    }

    /// Draws `view` in an on-screen window at 1x, for views (a scroll view)
    /// that an `ImageRenderer` does not draw.
    private func drawInWindow<V: View>(_ view: V, size: CGSize) throws -> Bitmap {
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first, "no window scene")
        let window = UIWindow(windowScene: scene)
        window.frame = CGRect(origin: .zero, size: size)
        let host = UIHostingController(rootView: view)
        window.rootViewController = host
        window.isHidden = false
        defer { window.isHidden = true }
        host.view.frame = window.bounds
        host.view.layoutIfNeeded()
        let format = UIGraphicsImageRendererFormat()
        format.scale = 1
        let image = UIGraphicsImageRenderer(size: size, format: format).image { _ in
            _ = window.drawHierarchy(in: window.bounds, afterScreenUpdates: true)
        }
        let cgImage = try XCTUnwrap(image.cgImage)
        var bytes = [UInt8](repeating: 0, count: cgImage.width * cgImage.height * 4)
        let context = try XCTUnwrap(CGContext(
            data: &bytes, width: cgImage.width, height: cgImage.height, bitsPerComponent: 8,
            bytesPerRow: cgImage.width * 4, space: CGColorSpace(name: CGColorSpace.sRGB)!,
            bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
        ))
        context.draw(cgImage, in: CGRect(x: 0, y: 0, width: cgImage.width, height: cgImage.height))
        return Bitmap(width: cgImage.width, height: cgImage.height, bytes: bytes)
    }

    // MARK: Type scale

    /// The in-app Text size moves every step with it, and the steps keep their
    /// order at every size.
    func testEveryTypeStepFollowsTheInAppTextSizeAndKeepsItsOrder() {
        for size in 12...18 {
            let sizes = Dictionary(uniqueKeysWithValues: AidenTypeScale.allCases.map { ($0, $0.pointSize(uiFontSize: size)) })
            XCTAssertEqual(sizes[.rowTitle], CGFloat(size), "a row title is the app's body text")
            XCTAssertGreaterThan(sizes[.statHero]!, sizes[.rowTitle]!)
            XCTAssertLessThan(sizes[.sectionCaption]!, sizes[.rowTitle]!)
            XCTAssertLessThan(sizes[.chipLabel]!, sizes[.rowTitle]!)
            XCTAssertLessThan(sizes[.pageTitle]!, sizes[.statHero]!)
            XCTAssertGreaterThan(sizes[.pageTitle]!, sizes[.rowTitle]!)
            XCTAssertLessThan(sizes[.control]!, sizes[.rowTitle]!)
            XCTAssertLessThan(sizes[.footnote]!, sizes[.control]!)
            XCTAssertLessThanOrEqual(sizes[.footnote]!, sizes[.rowValue]!)
            if size > 12 {
                for step in AidenTypeScale.allCases {
                    XCTAssertGreaterThanOrEqual(step.pointSize(uiFontSize: size), step.pointSize(uiFontSize: size - 1), "\(step)")
                }
            }
        }
    }

    /// At the default Text size a row is as large as the system's own body
    /// text, so screens on system styles and screens on the kit match.
    func testTheDefaultRowIsTheSystemBodySize() {
        let traits = UITraitCollection(preferredContentSizeCategory: .large)
        let body = UIFont.preferredFont(forTextStyle: .body, compatibleWith: traits).pointSize
        XCTAssertEqual(AidenTypeScale.rowTitle.pointSize(), body)
    }

    /// A row title set with `.aidenType` grows with the phone's text size and
    /// with the in-app Text size.
    func testATypeStepDrawsLargerAtALargerTextSize() throws {
        func height(_ dynamicType: DynamicTypeSize, uiFontSize: Int) throws -> Int {
            try draw(
                Text("Settings").aidenType(.rowTitle)
                    .fixedSize()
                    .environment(\.dynamicTypeSize, dynamicType)
                    .environment(\.aidenUIFontSize, uiFontSize)
            ).height
        }
        let base = try height(.large, uiFontSize: AidenSettingsTokens.defaultUIFontSize)
        let largerType = try height(.accessibility3, uiFontSize: AidenSettingsTokens.defaultUIFontSize)
        let largerSetting = try height(.large, uiFontSize: 18)
        XCTAssertGreaterThan(largerType, base, "Dynamic Type")
        XCTAssertGreaterThan(largerSetting, base, "in-app Text size")
    }

    /// At the largest accessibility size the Humanist face grows as much as
    /// the system face, not twice over.
    func testTheHumanistFaceScalesOnceAtTheLargestTextSize() throws {
        func height(_ font: AidenUIFontID) throws -> Double {
            Double(try draw(
                Text("Settings").aidenType(.rowTitle)
                    .fixedSize()
                    .environment(\.dynamicTypeSize, .accessibility5)
                    .environment(\.aidenUIFont, font)
            ).height)
        }
        let system = try height(.system)
        let humanist = try height(.humanist)
        XCTAssertLessThan(humanist, system * 1.5, "Humanist \(humanist) against system \(system)")
        XCTAssertGreaterThan(humanist, system / 1.5, "Humanist \(humanist) against system \(system)")
    }

    /// A face at a given size draws at that size whatever the phone's text
    /// size: callers scale first, so the face must not scale again. This is
    /// the app-wide typography modifier's path as well as the kit's.
    func testAnInAppFaceDrawsAtExactlyTheSizeItIsGiven() throws {
        for font in AidenUIFontID.allCases {
            func height(_ dynamicType: DynamicTypeSize) throws -> Int {
                try draw(
                    Text("Hg").font(font.font(size: 20))
                        .fixedSize()
                        .environment(\.dynamicTypeSize, dynamicType)
                ).height
            }
            let large = try height(.large)
            let accessibility = try height(.accessibility5)
            XCTAssertLessThanOrEqual(abs(large - accessibility), 1, "\(font): \(large) at Large, \(accessibility) at AX5")
        }
    }

    // MARK: Page and card

    /// A card always reads as a surface on its page: one tonal step apart in
    /// every theme, with no outline to carry it.
    func testACardStandsOffItsPageInEveryTheme() {
        for (name, p) in everyPalette {
            let ratio = Color.contrastRatio(AidenSettingsTokens.cardFillHex(p), AidenSettingsTokens.pageBackgroundHex(p))
            XCTAssertGreaterThanOrEqual(ratio, AidenSettingsTokens.cardToPageContrast, name)
        }
    }

    /// The page draws its background around a card of the card fill, in the
    /// theme whose canvas is the card's own white.
    func testTheGroupedPageDrawsTheCardOnThePageBackground() throws {
        let p = AidenThemeCatalog.palette(preset: .monochrome, scheme: .light)
        // The page scrolls, which an ImageRenderer leaves blank, so this one
        // is drawn in a window.
        let bitmap = try drawInWindow(
            AidenLargeTitlePage("Usage") {
                AidenSettingsSection { Color.clear.frame(height: 60) }
            }
            .environment(\.aidenPalette, p),
            size: CGSize(width: 320, height: 200)
        )
        // Wherever the safe area puts it, some line holds the card in the
        // middle and the page at the edge, outside the page padding.
        let cardLines = (0..<bitmap.height).filter { bitmap.matches(160, $0, AidenSettingsTokens.cardFillHex(p)) }
        XCTAssertGreaterThanOrEqual(cardLines.count, 50, "a 60pt card; the middle column reads \(bitmap.rgb(160, bitmap.height / 2))")
        for y in cardLines {
            XCTAssertTrue(bitmap.matches(4, y, AidenSettingsTokens.pageBackgroundHex(p)), "page beside the card at \(y): \(bitmap.rgb(4, y))")
        }
    }

    /// The secondary ink, which draws chevrons and an empty heatmap day,
    /// holds 3:1 on a card in every theme.
    func testSecondaryMarksHoldThreeToOneOnACardInEveryTheme() {
        for (name, p) in everyPalette {
            XCTAssertGreaterThanOrEqual(Color.contrastRatio(p.secondaryHex, AidenSettingsTokens.cardFillHex(p)), 3, name)
        }
    }

    /// A card draws one separator between each pair of rows, none above the
    /// first or below the last, and no outline.
    func testAGroupedCardSeparatesItsRowsAndHasNoOutline() throws {
        let bitmap = try draw(
            AidenGroupedCard {
                Color.clear.frame(width: 200, height: 40)
                Color.clear.frame(width: 200, height: 40)
                Color.clear.frame(width: 200, height: 40)
            }
        )
        let x = bitmap.width / 2
        var runs = 0
        var inRun = false
        for y in 0..<bitmap.height {
            let isCard = bitmap.matches(x, y, palette.raisedHex, tolerance: 2)
            if !isCard && !inRun { runs += 1 }
            inRun = !isCard
        }
        XCTAssertEqual(runs, 2, "three rows, two separators")
        XCTAssertTrue(bitmap.matches(x, 0, palette.raisedHex), "an outline along the top")
        XCTAssertTrue(bitmap.matches(x, bitmap.height - 1, palette.raisedHex), "an outline along the bottom")
    }

    /// A one-row card draws no separator at all.
    func testAOneRowCardDrawsNoSeparator() throws {
        let bitmap = try draw(
            AidenGroupedCard { Color.clear.frame(width: 200, height: 40) }
        )
        let x = bitmap.width / 2
        XCTAssertTrue((0..<bitmap.height).allSatisfy { bitmap.matches(x, $0, palette.raisedHex, tolerance: 2) })
    }

    /// The separator under an icon row starts at its title, past the icon
    /// column; under a text-only row it starts at the row padding. Both end at
    /// the row padding, where a value ends.
    func testEachSeparatorStartsAtItsOwnRowsTitle() throws {
        let bitmap = try draw(
            AidenGroupedCard {
                AidenSettingsRow(icon: "gearshape", title: "General")
                AidenSettingsRow(title: "Name")
                AidenSettingsRow(title: "Email")
            }
            .frame(width: 320)
        )
        // Probe mid-card: clear of the titles and of the rounded corners.
        let probe = bitmap.width / 2
        var separatorRows: [Int] = []
        var previous = -10
        for y in 0..<bitmap.height where !bitmap.matches(probe, y, palette.raisedHex, tolerance: 2) {
            if y > previous + 1 { separatorRows.append(y) }
            previous = y
        }
        XCTAssertEqual(separatorRows.count, 2, "three rows, two separators")
        guard separatorRows.count == 2 else { return }
        let starts = separatorRows.map { y in
            (0..<bitmap.width).first { !bitmap.matches($0, y, palette.raisedHex, tolerance: 2) } ?? -1
        }
        XCTAssertEqual(starts[0], Int(AidenSettingsTokens.separatorLeadingInset), accuracy: 1, "under the icon row")
        XCTAssertEqual(starts[1], Int(AidenSettingsTokens.textRowSeparatorInset), accuracy: 1, "under the text row")
        for y in separatorRows {
            let end = (0..<bitmap.width).last { !bitmap.matches($0, y, palette.raisedHex, tolerance: 2) } ?? -1
            XCTAssertEqual(end, bitmap.width - 1 - Int(AidenSettingsTokens.rowHPadding), accuracy: 1, "the trailing end")
        }
    }

    // MARK: Rows

    /// At an accessibility text size a row's value moves under its title, so
    /// neither is cut short; at the default size they share a line.
    func testARowStacksItsValueUnderItsTitleAtAccessibilitySizes() throws {
        func boxes(_ dynamicType: DynamicTypeSize) throws -> (title: Box, value: Box) {
            func row(_ accessory: AidenSettingsAccessory) throws -> Bitmap {
                try draw(
                    AidenSettingsRow(title: "Theme", accessory: accessory)
                        .frame(width: 320)
                        .background(palette.raised)
                        .environment(\.dynamicTypeSize, dynamicType)
                )
            }
            let titleOnly = try row(.none)
            let withValue = try row(.value("Slate"))
            let title = try XCTUnwrap(titleOnly.bounds { !titleOnly.matches($0, $1, palette.raisedHex, tolerance: 8) })
            let value = try XCTUnwrap(withValue.bounds { x, y in
                !withValue.matches(x, y, palette.raisedHex, tolerance: 8)
                    && (y >= titleOnly.height || titleOnly.matches(x, y, palette.raisedHex, tolerance: 8))
            })
            return (title, value)
        }
        let large = try boxes(.large)
        XCTAssertGreaterThan(large.value.minX, large.title.maxX, "the value sits after the title")
        XCTAssertLessThan(large.value.minY, large.title.maxY, "on the title's line")

        let accessibility = try boxes(.accessibility5)
        XCTAssertGreaterThan(accessibility.value.minY, accessibility.title.maxY, "the value sits under the title")
    }

    /// At an accessibility size a row with a symbol gives its title the whole
    /// width, so the two kinds of row are the same height and no word breaks.
    func testASymbolTakesNoWidthFromTheTitleAtAccessibilitySizes() throws {
        func size(icon: String?, _ dynamicType: DynamicTypeSize) throws -> (ink: Box, height: Int) {
            let bitmap = try draw(
                AidenSettingsRow(icon: icon, title: "Appearance", accessory: .chevron)
                    .frame(width: 370)
                    .background(palette.raised)
                    .environment(\.dynamicTypeSize, dynamicType)
            )
            let ink = try XCTUnwrap(bitmap.bounds { !bitmap.matches($0, $1, palette.raisedHex, tolerance: 8) })
            return (ink, bitmap.height)
        }
        let plain = try size(icon: nil, .accessibility5)
        let symbol = try size(icon: "circle.lefthalf.filled", .accessibility5)
        XCTAssertEqual(symbol.height, plain.height)
        XCTAssertEqual(symbol.ink.minX, plain.ink.minX)
    }

    /// A menu's up and down chevron is at the row's end, level with its middle,
    /// when the value has moved under the title.
    func testAMenuRowsChevronStaysAtTheEndCentredWhenTheValueMovesDown() throws {
        let bitmap = try draw(
            AidenSettingsRow(title: "Voice input", accessory: .valueMenu("On device"))
                .frame(width: 370)
                .background(palette.raised)
                .environment(\.dynamicTypeSize, .accessibility5)
        )
        let chevronColumn = 370 - Int(AidenSettingsTokens.rowHPadding) - 12
        let chevron = try XCTUnwrap(bitmap.bounds { x, y in
            x >= chevronColumn && !bitmap.matches(x, y, palette.raisedHex, tolerance: 8)
        })
        XCTAssertEqual((chevron.minY + chevron.maxY) / 2, bitmap.height / 2, accuracy: 2)
    }

    // MARK: Code font

    /// Every code font draws a narrow and a wide letter equally wide, and grows
    /// with the reader's text size.
    func testEveryCodeFontIsFixedWidthAndGrowsWithTheTextSize() throws {
        struct Sample: View {
            let text: String
            @Environment(\.aidenCodeTypography) private var typography
            var body: some View { Text(verbatim: text).font(typography.swiftUIFont()).fixedSize() }
        }
        for font in AidenCodeFontID.allCases {
            func width(_ text: String, _ size: DynamicTypeSize = .large) throws -> Int {
                try draw(
                    Sample(text: text)
                        .environment(\.aidenCodeTypography, AidenCodeTypography(font: font, size: 14))
                        .environment(\.dynamicTypeSize, size)
                ).width
            }
            XCTAssertEqual(try width("iiiiiiiiii"), try width("WWWWWWWWWW"), "\(font)")
            XCTAssertGreaterThan(Double(try width("code", .accessibility3)), Double(try width("code")) * 1.5, "\(font)")
        }
    }

    // MARK: Theme grid

    /// A theme's name is never shrunk or cut: there are as many columns as
    /// leave the longest whole, up to five.
    func testTheThemeGridFitsItsLongestNameInEveryColumn() {
        for (width, name) in [(346.0, 76.0), (295, 76), (346, 110), (346, 250), (640, 76), (200, 300)] as [(CGFloat, CGFloat)] {
            let count = AidenThemeGridColumns.count(width: width, nameWidth: name)
            XCTAssertTrue((1...AidenThemeGridColumns.most).contains(count))
            let column = (width - CGFloat(count - 1) * AidenSpacing.xs) / CGFloat(count)
            if count > 1 { XCTAssertGreaterThanOrEqual(column, name, "\(count) columns in \(width)") }
        }
        XCTAssertEqual(AidenThemeGridColumns.count(width: 640, nameWidth: 76), 5)
        XCTAssertEqual(AidenThemeGridColumns.count(width: 346, nameWidth: 76), 4)
    }

    /// Below the accessibility sizes a value stays on its title's line while it
    /// fits, and is given its own lines rather than being cut short.
    func testAValueThatDoesNotFitMovesUnderItsTitle() throws {
        func height(_ value: LocalizedStringKey, _ size: DynamicTypeSize) throws -> Int {
            try draw(
                AidenSettingsRow(icon: "star", title: "Default computer", accessory: .value(value))
                    .frame(width: 370)
                    .environment(\.dynamicTypeSize, size)
            ).height
        }
        let oneLine = Int(AidenSettingsTokens.rowMinHeight)
        XCTAssertEqual(try height("Studio Mac", .large), oneLine)
        XCTAssertGreaterThan(try height("Upstairs Office MacBook Pro", .large), oneLine)
        XCTAssertGreaterThan(try height("Studio Mac", .xxxLarge), oneLine)
    }

    // MARK: Status

    /// A status is a word on its row's own ground, with no fill or border
    /// round it: every pixel lies between the ground and the word's colour.
    /// The word is drawn in its tone, or in the secondary ink when dimmed.
    func testAStatusIsAWordWithNothingBehindIt() throws {
        for scheme in [ColorScheme.light, .dark] {
            let p = AidenThemeCatalog.palette(preset: .slate, scheme: scheme)
            for tone in AidenStatusTone.allCases {
                for isDimmed in [false, true] {
                    for (kind, view) in [
                        ("text", AnyView(AidenStatusText("Paused", tone: tone, isDimmed: isDimmed))),
                        ("chip", AnyView(AidenStatusChip("Paused", tone: tone, isDimmed: isDimmed))),
                    ] {
                        let bitmap = try draw(view.padding(10).background(p.canvas), palette: p, scale: 2)
                        let label = "\(scheme) \(tone) \(kind)\(isDimmed ? " dimmed" : "")"
                        let ink = isDimmed ? p.secondaryHex : tone.textHex(p)
                        XCTAssertNotNil(bitmap.bounds { bitmap.matches($0, $1, ink, tolerance: 12) }, "\(label): no word in \(ink)")
                        // A capsule would tint the gaps inside the word's box.
                        let word = try XCTUnwrap(bitmap.bounds { !bitmap.matches($0, $1, p.canvasHex, tolerance: 3) }, label)
                        XCTAssertGreaterThanOrEqual(word.minX, 18, "\(label): something is drawn before the word")
                        let pixels = (word.minX...word.maxX).flatMap { x in (word.minY...word.maxY).map { (x, $0) } }
                        let bare = pixels.filter { bitmap.matches($0.0, $0.1, p.canvasHex, tolerance: 1) }
                        XCTAssertGreaterThan(Double(bare.count) / Double(pixels.count), 0.3, "\(label): a fill behind the word")
                    }
                }
            }
        }
    }

    /// Every tone's word reads at 4.5:1 wherever a status sits, in every theme.
    func testAStatusWordReadsOnItsGroundInEveryTheme() {
        for (name, p) in everyPalette {
            for tone in AidenStatusTone.allCases {
                for ground in [p.canvasHex, p.raisedHex, AidenSettingsTokens.pageBackgroundHex(p)] {
                    XCTAssertGreaterThanOrEqual(Color.contrastRatio(tone.textHex(p), ground), 4.5, "\(name) \(tone) on \(ground)")
                }
            }
        }
    }

    /// The default accent is ink, so Working has a colour of its own, and it
    /// can't be taken for done, waiting or failed.
    func testWorkingHasItsOwnColourInTheDefaultTheme() {
        for scheme in [ColorScheme.light, .dark] {
            let p = AidenThemeCatalog.palette(preset: .aiden, scheme: scheme)
            let others = AidenStatusTone.allCases.filter { $0 != .working }.map { $0.textHex(p) }
            XCTAssertFalse(others.contains(AidenStatusTone.working.textHex(p)), "\(scheme)")
        }
    }

    func testWarningAndDangerDifferWithoutColour() throws {
        let warning = try XCTUnwrap(AidenStatusTone.warning.symbolWithoutColor)
        let danger = try XCTUnwrap(AidenStatusTone.danger.symbolWithoutColor)
        XCTAssertNotEqual(warning, danger)
    }

    /// The detail follows the word on its line, in the secondary ink.
    func testAStatusDetailFollowsTheWordInTheQuieterInk() throws {
        func drawn(_ detail: String?) throws -> Bitmap {
            try draw(AidenStatusText("Failed", tone: .danger, detail: detail).background(palette.canvas), scale: 2)
        }
        let word = try drawn(nil)
        let both = try drawn("Aiden Agent")
        XCTAssertGreaterThan(both.width, word.width)
        XCTAssertEqual(both.height, word.height, "the detail took a second line")
        let danger = try XCTUnwrap(both.bounds { both.matches($0, $1, palette.dangerTextHex, tolerance: 12) })
        let quiet = try XCTUnwrap(both.bounds { both.matches($0, $1, palette.secondaryHex, tolerance: 12) })
        XCTAssertGreaterThan(quiet.minX, danger.maxX)
    }

    // MARK: Pill segmented control

    /// VoiceOver's swipe moves one option at a time and stops at the ends.
    func testThePillStepsOneOptionAtATimeAndStopsAtTheEnds() {
        let options = ["Daily", "Weekly", "Monthly"]
        typealias Pill = AidenPillSegmentedControl<String>
        XCTAssertEqual(Pill.step(from: "Daily", by: 1, in: options), "Weekly")
        XCTAssertEqual(Pill.step(from: "Monthly", by: 1, in: options), "Monthly")
        XCTAssertEqual(Pill.step(from: "Daily", by: -1, in: options), "Daily")
        XCTAssertEqual(Pill.step(from: "Weekly", by: -1, in: options), "Daily")
        XCTAssertEqual(Pill.step(from: "Yearly", by: 1, in: options), "Weekly", "an unknown choice starts from the first")
        XCTAssertNil(Pill.step(from: "Daily", by: 1, in: []))
    }

    /// The adjustable action writes the new choice through the binding, and
    /// writes nothing once it is at the end.
    func testThePillsAdjustableActionWritesTheBinding() {
        var stored = "Daily"
        var writes = 0
        let pill = AidenPillSegmentedControl(
            selection: Binding(get: { stored }, set: { stored = $0; writes += 1 }),
            options: ["Daily", "Weekly", "Monthly"],
            accessibilityLabel: "Period"
        ) { "\($0)" }
        pill.move(by: 1)
        XCTAssertEqual(stored, "Weekly")
        pill.move(by: 1)
        pill.move(by: 1)
        XCTAssertEqual(stored, "Monthly")
        XCTAssertEqual(writes, 2, "nothing to write past the last option")
        pill.move(by: -1)
        XCTAssertEqual(stored, "Weekly")
    }

    /// A choice that only asks a question first (Access, which confirms) has
    /// chosen nothing yet, so it must not feel like a choice made.
    func testAPillChoiceThatIsRefusedDoesNotCountAsTaken() {
        typealias Pill = AidenPillSegmentedControl<String>
        var stored = "Ask"
        let plain = Binding(get: { stored }, set: { stored = $0 })
        XCTAssertTrue(Pill.took({ plain.wrappedValue = "Full" }, in: plain))
        XCTAssertFalse(Pill.took({ plain.wrappedValue = "Full" }, in: plain), "already chosen")
        let refusing = Binding(get: { "Ask" }, set: { _ in })
        XCTAssertFalse(Pill.took({ refusing.wrappedValue = "Full" }, in: refusing))
    }

    /// Every option is a 44pt target, and at accessibility sizes the options
    /// stack instead of squeezing their labels.
    func testThePillKeepsFullTargetsAndStacksAtAccessibilitySizes() throws {
        func height(_ dynamicType: DynamicTypeSize) throws -> Int {
            try draw(
                AidenPillSegmentedControl(
                    selection: .constant("Daily"),
                    options: ["Daily", "Weekly", "Monthly"],
                    accessibilityLabel: "Period"
                ) { "\($0)" }
                .frame(width: 320)
                .environment(\.dynamicTypeSize, dynamicType)
            ).height
        }
        let large = try height(.large)
        let accessibility = try height(.accessibility5)
        XCTAssertGreaterThanOrEqual(large, 44)
        XCTAssertGreaterThanOrEqual(accessibility, 3 * 44, "three options, one under another")
    }

    /// Every label reads at 4.5:1 on what's behind it, chosen or not, in every
    /// theme, with and without Increase Contrast. The thumb is a visible step
    /// off its track, and a full 3:1 when more contrast is asked for.
    func testThePillReadsAndShowsItsThumbInEveryTheme() {
        for (name, p) in everyPalette {
            for increased in [false, true] {
                let colors = AidenSegmentColors(p, increasedContrast: increased)
                let label = "\(name)\(increased ? ", increased" : "")"
                XCTAssertGreaterThanOrEqual(Color.contrastRatio(colors.selectedLabelHex, colors.thumbHex), 4.5, label)
                XCTAssertGreaterThanOrEqual(Color.contrastRatio(colors.labelHex, colors.trackHex), 4.5, label)
                XCTAssertGreaterThanOrEqual(Color.contrastRatio(colors.thumbHex, colors.trackHex), increased ? 3 : 1.15, label)
            }
        }
    }

    /// The quiet thumb is too faint to say which option is chosen by itself,
    /// so the chosen label is also heavier: it lays down more ink.
    func testThePillsChosenLabelIsHeavier() throws {
        let colors = AidenSegmentColors(palette, increasedContrast: false)
        func ink(chosen: String, groundHex: String) throws -> Int {
            let bitmap = try draw(
                AidenPillSegmentedControl(
                    selection: .constant(chosen), options: ["Week", "None"], accessibilityLabel: "Period"
                ) { "\($0)" }
                .frame(width: 240),
                scale: 3
            )
            // Inside the first segment, clear of the thumb's edges.
            var count = 0
            for y in 45..<(bitmap.height - 45) {
                for x in 60..<(bitmap.width / 2 - 60) where !bitmap.matches(x, y, groundHex, tolerance: 90) { count += 1 }
            }
            return count
        }
        let heavy = try ink(chosen: "Week", groundHex: colors.thumbHex)
        let regular = try ink(chosen: "None", groundHex: colors.trackHex)
        XCTAssertGreaterThan(regular, 0)
        XCTAssertGreaterThan(Double(heavy), Double(regular) * 1.1)
    }

    // MARK: Heatmap

    /// An empty day stays untinted; any activity shows; the busiest day is full strength.
    func testHeatmapIntensityShowsEveryActiveDayAndPeaksAtTheBusiest() throws {
        typealias Map = AidenHeatmap<AidenUsageHeatmapDay>
        XCTAssertNil(Map.intensity(0, maximum: 100))
        XCTAssertNil(Map.intensity(5, maximum: 0))
        XCTAssertEqual(try XCTUnwrap(Map.intensity(100, maximum: 100)), 1, accuracy: 0.0001)
        let quiet = try XCTUnwrap(Map.intensity(1, maximum: 10_000))
        XCTAssertGreaterThanOrEqual(quiet, 0.2, "a quiet day next to a busy one still shows")
        let values = [1.0, 10, 100, 1000, 10_000].compactMap { Map.intensity($0, maximum: 10_000) }
        XCTAssertEqual(values, values.sorted())
        XCTAssertEqual(Set(values).count, values.count)
    }

    /// An empty day draws a dot of the secondary ink, where a faint square
    /// would vanish into the card.
    func testAnEmptyHeatmapDayDrawsAVisibleDot() throws {
        let days = (1...10).map { AidenUsageHeatmapDay(date: "2026-11-\($0)", tokens: 0) }
        let bitmap = try draw(
            AidenHeatmap(days: days, value: { Double($0.tokens) }, accessibilitySummary: "No activity")
                .frame(width: 300)
                .background(palette.raised),
            scale: 2
        )
        // The first square spans (300 - 9 * 4) / 10 = 26.4pt; its centre is 13.2pt in.
        let centre = Int(13.2 * 2)
        XCTAssertTrue(bitmap.matches(centre, centre, palette.secondaryHex, tolerance: 6), "\(bitmap.rgb(centre, centre))")
    }

    /// While loading, a square is a whole skeleton square, never the empty
    /// day's dot, so loading doesn't read as a month with nothing in it.
    func testALoadingHeatmapDrawsSkeletonSquaresNotEmptyDays() throws {
        let days = (1...10).map { AidenUsageHeatmapDay(date: "2026-11-\($0)", tokens: 0) }
        func drawn(isPlaceholder: Bool) throws -> Bitmap {
            try draw(
                AidenHeatmap(days: days, isPlaceholder: isPlaceholder, value: { Double($0.tokens) }, accessibilitySummary: "Loading")
                    .frame(width: 300)
                    .background(palette.raised),
                scale: 2
            )
        }
        let centre = Int(13.2 * 2)
        // Outside the empty day's dot (7.9pt wide), still inside the 26.4pt square.
        let edge = Int(5 * 2)

        let empty = try drawn(isPlaceholder: false)
        XCTAssertNotEqual(empty.rgb(edge, centre), empty.rgb(centre, centre), "An empty day is a dot")

        let loading = try drawn(isPlaceholder: true)
        XCTAssertFalse(loading.matches(centre, centre, palette.secondaryHex, tolerance: 6), "\(loading.rgb(centre, centre))")
        XCTAssertEqual(loading.rgb(edge, centre), loading.rgb(centre, centre), "A loading day is a filled square")
        XCTAssertFalse(loading.matches(centre, centre, palette.raisedHex, tolerance: 2), "The square shows on the card")
    }
}
