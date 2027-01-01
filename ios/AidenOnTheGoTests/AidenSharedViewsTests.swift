import SwiftUI
import XCTest
@testable import AidenOnTheGo

@MainActor
final class AidenSharedViewsTests: XCTestCase {
    // MARK: Row time

    private func calendar(_ locale: String = "en_GB") -> Calendar {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(identifier: "Europe/Paris")!
        calendar.locale = Locale(identifier: locale)
        return calendar
    }

    private func date(_ year: Int, _ month: Int, _ day: Int, _ hour: Int, _ minute: Int = 0) -> Date {
        calendar().date(from: DateComponents(year: year, month: month, day: day, hour: hour, minute: minute))!
    }

    func testRowTimeCountsWhileItIsRecentThenNamesTheTimeOrDay() {
        let now = date(2026, 12, 31, 16)
        func text(_ date: Date) -> String { AidenRowTime.text(for: date, now: now, calendar: calendar()) }
        XCTAssertEqual(text(now), "Now")
        XCTAssertEqual(text(now - 59), "Now")
        XCTAssertEqual(text(now + 120), "Now", "a computer's clock runs ahead")
        XCTAssertEqual(text(now - 60), "1m")
        XCTAssertEqual(text(now - 59 * 60), "59m")
        XCTAssertEqual(text(now - 3600), "1h")
        XCTAssertEqual(text(date(2026, 12, 31, 10, 1)), "5h")
        XCTAssertEqual(text(date(2026, 12, 31, 8)), "08:00", "this morning")
        XCTAssertEqual(text(date(2026, 12, 30, 23)), "Yesterday")
        XCTAssertEqual(text(date(2026, 12, 30, 0)), "Yesterday")
        XCTAssertEqual(text(date(2026, 12, 29, 23)), "29 Dec")
        XCTAssertEqual(text(date(2025, 12, 31, 16)), "31 Dec 2025", "another year says so")
    }

    /// Just after midnight an event from an hour ago is still "1h", not Yesterday.
    func testRowTimeKeepsCountingAcrossMidnight() {
        let now = date(2026, 12, 31, 0, 30)
        XCTAssertEqual(AidenRowTime.text(for: now - 3600, now: now, calendar: calendar()), "1h")
    }

    func testRowTimeIsSpokenInWords() {
        let now = date(2026, 12, 31, 16)
        func spoken(_ date: Date) -> String { AidenRowTime.spoken(for: date, now: now, calendar: calendar()) }
        XCTAssertEqual(spoken(now), "Just now")
        XCTAssertEqual(spoken(now - 60), "1 minute ago")
        XCTAssertEqual(spoken(now - 5 * 60), "5 minutes ago")
        XCTAssertEqual(spoken(now - 3 * 3600), "3 hours ago")
        XCTAssertEqual(spoken(date(2026, 12, 31, 8)), "08:00")
        XCTAssertEqual(spoken(date(2026, 12, 30, 9)), "Yesterday")
        XCTAssertEqual(spoken(date(2026, 12, 12, 9)), "12 December")
    }

    func testRowTimeFollowsTheLocalesClockAndDateOrder() {
        let now = date(2026, 12, 31, 16)
        let morning = AidenRowTime.text(for: date(2026, 12, 31, 8), now: now, calendar: calendar("en_US"))
        XCTAssertTrue(morning.hasPrefix("8:00") && morning.hasSuffix("AM"), morning)
        XCTAssertEqual(AidenRowTime.text(for: date(2026, 12, 12, 9), now: now, calendar: calendar("en_US")), "Dec 12")
    }

    // MARK: Text row

    func testARowIsSpokenTitleFirstThenItsStatePlaceTimeAndMarks() {
        let row = AidenTextRow(
            title: "Fix the flaky test",
            status: AidenRowStatus("Needs approval", tone: .warning),
            detail: "Aiden Agent · Studio Mac",
            time: "5m",
            spokenTime: "5 minutes ago",
            marks: [.fork, .pinned],
            isUnread: true
        )
        XCTAssertEqual(
            row.spokenLabel,
            "Fix the flaky test, Needs approval, Aiden Agent, Studio Mac, 5 minutes ago, Fork, Pinned, Unread"
        )
        XCTAssertEqual(AidenTextRow(title: "Draft", time: "Now").spokenLabel, "Draft, Now")
    }

    func testARowIsTallerWithASecondLineAndGrowsAtAccessibilitySizes() {
        func height(_ row: some View, _ size: DynamicTypeSize = .large) -> CGFloat {
            fittedSize(row.dynamicTypeSize(size), width: 370).height
        }
        let plain = AidenTextRow(title: "Draft release notes", time: "Now")
        let status = AidenTextRow(title: "Scout", status: AidenRowStatus("Failed", tone: .danger), detail: "Brief", time: "8:00")
        XCTAssertEqual(height(plain), AidenSettingsTokens.rowMinHeight, accuracy: 0.5)
        XCTAssertEqual(height(status), AidenSettingsTokens.twoLineRowMinHeight, accuracy: 0.5)
        XCTAssertGreaterThan(height(status, .accessibility3), height(plain, .accessibility3))
        XCTAssertGreaterThan(height(plain, .accessibility3), height(plain))
    }

    // MARK: Quiet line

    /// A line that opens something is a full 44pt target, however short its text.
    func testAQuietLineIsAFullTarget() {
        XCTAssertGreaterThanOrEqual(fittedSize(AidenQuietLine("Read 4 files") {}, width: 300).height, 44)
    }

    // MARK: Confirm card

    /// The card hugs its words when they fit, and stays on the screen when
    /// they don't.
    func testAConfirmCardNeverOutgrowsTheScreen() {
        func height(_ size: DynamicTypeSize, in available: CGFloat) -> CGFloat {
            let card = AidenConfirmCard(
                title: "Delete Relay?",
                message: "Its chats stay in Chats. Its memory and routines are removed. This can't be undone from this phone.",
                confirmTitle: "Delete Bot",
                onCancel: {},
                onConfirm: {}
            )
            return UIHostingController(rootView: card.dynamicTypeSize(size))
                .sizeThatFits(in: CGSize(width: 340, height: available)).height
        }
        // What a 667pt phone leaves inside the card's margins.
        let smallPhone: CGFloat = 600
        XCTAssertLessThan(height(.large, in: smallPhone), 320)
        XCTAssertGreaterThan(height(.accessibility5, in: 5000), smallPhone, "the words need more than the phone")
        XCTAssertLessThanOrEqual(height(.accessibility5, in: smallPhone), smallPhone)
    }

    /// Words too long for the phone scroll under the title, and both buttons
    /// stay whole at the bottom of the card.
    func testAConfirmCardsButtonsStayInSightUnderLongWords() throws {
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        window.frame = CGRect(x: 0, y: 0, width: 340, height: 600)
        defer { window.isHidden = true }
        window.rootViewController = UIHostingController(rootView: AidenConfirmCard(
            title: "Forget Laptop?",
            message: "Its chats stay on that computer. This phone forgets its key, and you pair again to come back.",
            confirmTitle: "Forget",
            onCancel: {},
            onConfirm: {}
        ).dynamicTypeSize(.accessibility5))
        window.isHidden = false
        window.layoutIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.2))
        let scrolls = descendants(of: window).compactMap { $0 as? UIScrollView }
        let scroll = try XCTUnwrap(scrolls.first, "the words don't scroll")
        XCTAssertGreaterThan(scroll.contentSize.height, scroll.bounds.height)
        // Two 44pt buttons, at least, fit between the words and the card's end.
        let words = scroll.convert(scroll.bounds, to: window)
        XCTAssertGreaterThan(words.height, 60, "no room was left to read")
        XCTAssertGreaterThanOrEqual(window.bounds.maxY - words.maxY, 2 * 44 + AidenSpacing.s)
    }

    private func descendants(of view: UIView) -> [UIView] {
        view.subviews + view.subviews.flatMap { descendants(of: $0) }
    }

    // MARK: Inbox prompt card

    /// The card is never wider than the phone it is offered, with the longest
    /// status and a long wait at the largest text size.
    func testAnInboxPromptCardFitsTheSmallestPhoneAtTheLargestText() {
        for (asksApproval, width) in [(true, 351.0), (false, 351), (true, 296)] as [(Bool, CGFloat)] {
            let card = AidenInboxPromptCard(
                title: "Fix the flaky upload test",
                asksApproval: asksApproval,
                since: Date().addingTimeInterval(-12 * 60),
                entry: .loading,
                failure: nil,
                open: {},
                choose: { _ in },
                reply: { _ in }
            )
            XCTAssertLessThanOrEqual(fittedSize(card.dynamicTypeSize(.accessibility5), width: width).width, width)
        }
    }

    // MARK: Page header

    /// The title sits in the middle of the bar, steps aside for a wider action
    /// and gives up width rather than run under either side.
    func testTheHeaderTitleIsCentredUntilASideNeedsTheRoom() {
        let centred = AidenPageHeaderLayout.titleSpan(ideal: 100, leading: 44, trailing: 44, in: 370)
        XCTAssertEqual(centred.x, 135)
        XCTAssertEqual(centred.width, 100)

        let moved = AidenPageHeaderLayout.titleSpan(ideal: 160, leading: 44, trailing: 120, in: 370)
        XCTAssertEqual(moved.width, 160)
        XCTAssertLessThanOrEqual(moved.x + moved.width, 370 - 120 - AidenPageHeaderLayout.gap)
        XCTAssertGreaterThanOrEqual(moved.x, 44 + AidenPageHeaderLayout.gap)

        let cut = AidenPageHeaderLayout.titleSpan(ideal: 600, leading: 44, trailing: 120, in: 370)
        XCTAssertEqual(cut.x, 44 + AidenPageHeaderLayout.gap)
        XCTAssertEqual(cut.x + cut.width, 370 - 120 - AidenPageHeaderLayout.gap)
    }

    // MARK: Horizontal pan

    /// A drag that is mostly up or down is left to the list under the finger.
    func testTheHorizontalPanBeginsOnlyOnASidewaysDrag() {
        XCTAssertTrue(AidenHorizontalPan.shouldBegin(velocity: CGPoint(x: -200, y: 80)))
        XCTAssertFalse(AidenHorizontalPan.shouldBegin(velocity: CGPoint(x: 80, y: 200)))
        XCTAssertFalse(AidenHorizontalPan.shouldBegin(velocity: CGPoint(x: 100, y: -100)))
        XCTAssertFalse(AidenHorizontalPan.shouldBegin(velocity: .zero))
    }

    /// UIKit still reports the speed of a finger that stopped before it lifted.
    func testAFingerThatStoodStillBeforeLiftingIsntAFlick() {
        XCTAssertEqual(AidenHorizontalPan.releaseVelocity(-900, stoodStill: 0.016), -900)
        XCTAssertEqual(AidenHorizontalPan.releaseVelocity(-900, stoodStill: 0.3), 0)
    }

    // MARK: Dark surface

    /// A surface over the camera takes the person's dark theme while the app is light.
    func testADarkSurfaceUsesThePersonsDarkTheme() throws {
        let defaults = try XCTUnwrap(UserDefaults(suiteName: #function))
        defer { defaults.removePersistentDomain(forName: #function) }
        let appearance = AidenAppearanceStore(defaults: defaults)
        appearance.mode = .light
        appearance.darkPreset = .berry
        var seen: (canvas: String, preset: AidenThemePresetID, scheme: ColorScheme)?
        let renderer = ImageRenderer(
            content: Probe { seen = ($0, $1, $2) }.frame(width: 10, height: 10).aidenDarkSurface().environment(appearance)
        )
        XCTAssertNotNil(renderer.cgImage)
        XCTAssertEqual(seen?.canvas, AidenThemeCatalog.palette(preset: .berry, scheme: .dark).canvasHex)
        XCTAssertEqual(seen?.preset, .berry)
        XCTAssertEqual(seen?.scheme, .dark)
    }

    private struct Probe: View {
        @Environment(\.aidenPalette) private var palette
        @Environment(\.aidenThemePreset) private var preset
        @Environment(\.colorScheme) private var scheme
        let report: (String, AidenThemePresetID, ColorScheme) -> Void

        var body: some View {
            report(palette.canvasHex, preset, scheme)
            return Color.clear
        }
    }

    private func fittedSize(_ view: some View, width: CGFloat) -> CGSize {
        UIHostingController(rootView: view).sizeThatFits(in: CGSize(width: width, height: .greatestFiniteMagnitude))
    }
}
