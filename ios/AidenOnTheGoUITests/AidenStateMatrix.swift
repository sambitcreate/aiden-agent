import XCTest

/// Launches the real app shell against the demo machines and captures screens.
///
/// A UI test cannot import the app, so this file knows the launch contract only
/// by name: `-AidenDemoScenario` (Debug builds), the
/// appearance keys the app reads from `UserDefaults`, and the system content size
/// override. Launch
/// arguments of the form `-key value` land in the app's argument domain, so the
/// app reads them like any stored preference and nothing is written to disk.
enum AidenStateMatrix {
    enum Scenario: String, CaseIterable {
        case one, four, empty, busy
        case offlineMix = "offline-mix"
        case oldHost = "old-host"
        /// Every screen has data: two Bots (one running), an archived
        /// workspace, usage, scheduled tasks, Bot memory and git.
        case full
        /// `full`, plus a server that is asleep and a Bot computer that is off.
        case fleet
    }

    enum Appearance: String, CaseIterable {
        case light, dark
    }

    /// The content sizes the matrix covers. `UICTContentSizeCategory…` is the
    /// spelling `UIPreferredContentSizeCategoryName` expects.
    enum ContentSize: String, CaseIterable {
        case large = "UICTContentSizeCategoryL"
        case accessibilityExtraExtraExtraLarge = "UICTContentSizeCategoryAccessibilityXXXL"
        /// Whatever the simulator is set to, with no override. The audit's Dynamic
        /// Type checks change the size themselves, which an override would pin.
        case system = ""

        static var allCases: [Self] { [.large, .accessibilityExtraExtraExtraLarge] }

        var label: String {
            switch self {
            case .large: "large"
            case .accessibilityExtraExtraExtraLarge: "accessibilityExtraExtraExtraLarge"
            case .system: "system"
            }
        }
    }

    /// Launches the app. `theme` is a preset id (`aiden`, `slate`, ...) applied
    /// to both appearances; nil keeps the app default. `startingTab` is the
    /// tab's saved name (`chats`, `inbox`, `bots`, `workspaces`); nil starts
    /// where a first launch does.
    static func launch(
        scenario: Scenario,
        appearance: Appearance = .light,
        contentSize: ContentSize = .large,
        theme: String? = nil,
        startingTab: String? = "inbox",
        extraArguments: [String] = []
    ) -> XCUIApplication {
        let app = XCUIApplication()
        var arguments = [
            "-AidenDemoScenario", scenario.rawValue,
            "-aiden.appearance.mode", appearance.rawValue,
            // Every launch starts on the shell's default area with no chat open. The
            // app stores its navigation as Data, so a string here reads as "nothing
            // saved" and the stored value from an earlier launch is ignored.
            "-aiden.product-navigation.v1", "reset",
            "-aiden.product-navigation.v2", "reset",
            "-aiden.product-navigation.v3", navigationArgument(startingTab: startingTab),
            // No drawer pins left from an earlier launch: the store reads Data.
            "-aiden.drawer-pins.v1", "reset",
            // Keep the simulator in the same language as the strings the tests look for.
            "-AppleLanguages", "(en)",
            "-AppleLocale", "en_US",
        ]
        if contentSize != .system {
            arguments += ["-UIPreferredContentSizeCategoryName", contentSize.rawValue]
        }
        if let theme {
            arguments += ["-aiden.appearance.lightPreset", theme, "-aiden.appearance.darkPreset", theme]
        }
        // The ambient background stays off unless a test turns it on, so
        // screenshots and element queries are not affected by its motion.
        if !extraArguments.contains("-aiden.appearance.aurora") {
            arguments += ["-aiden.appearance.aurora", "off"]
        }
        app.launchArguments = arguments + extraArguments
        app.launch()
        if launchedWithoutArguments(app) {
            XCTContext.runActivity(named: "Relaunch: iOS had started the app without the launch arguments") { _ in
                app.terminate()
                app.launch()
            }
        }
        return app
    }

    /// Whether the app on screen never got its launch arguments. When Xcode
    /// installs the app, iOS starts it in the background for any Live Activity
    /// an earlier test left behind. If that start comes first, `launch()` joins
    /// that process and its arguments are dropped. Every scenario pairs a
    /// computer, so a first screen with none is that process. Only the first
    /// launch after an install can lose this race, so launching again is enough.
    private static func launchedWithoutArguments(_ app: XCUIApplication) -> Bool {
        let noComputers = app.staticTexts["No computers connected"].firstMatch
        let deadline = Date().addingTimeInterval(10)
        repeat {
            if noComputers.exists { return true }
            if firstScreen(in: app).exists { return noComputers.exists }
            RunLoop.current.run(until: Date().addingTimeInterval(0.1))
        } while Date() < deadline
        return false
    }

    /// The saved navigation a launch starts from: only a tab, no chat open.
    /// Data in a launch argument is written `<hex>`; nil reads as nothing
    /// saved, as on a first launch.
    static func navigationArgument(startingTab: String?) -> String {
        guard let startingTab else { return "reset" }
        let json = Data("{\"tab\":\"\(startingTab)\"}".utf8)
        return "<" + json.map { String(format: "%02x", $0) }.joined() + ">"
    }

    /// What shows once the first screen is up.
    static func firstScreen(in app: XCUIApplication) -> XCUIElement {
        tab("Chats", in: app)
    }

    /// Chats' root: Home's own header at compact width, where the navigation
    /// bar is hidden, or the Chats list's navigation bar beside the list.
    static func homeRoot(in app: XCUIApplication) -> XCUIElement {
        app.descendants(matching: .any).matching(NSPredicate(
            format: "identifier == %@ OR (elementType == %d AND identifier == %@)",
            "aiden.home.menu", XCUIElement.ElementType.navigationBar.rawValue, "Chats"
        )).firstMatch
    }

    /// What shows at a tab's root: for Chats and its Inbox, their own header's
    /// button at compact width, or beside the list the chosen side of the
    /// filter or that list's navigation bar; else the tab's navigation bar.
    static func tabRoot(_ title: String, in app: XCUIApplication) -> XCUIElement {
        guard let filter = chatsFilterIdentifier(title) else { return app.navigationBars[title] }
        return app.descendants(matching: .any).matching(NSPredicate(
            format: "identifier == %@ OR (identifier == %@ AND selected == true) OR (elementType == %d AND identifier == %@)",
            title == "Inbox" ? "aiden.inbox.back" : "aiden.home.menu",
            filter, XCUIElement.ElementType.navigationBar.rawValue, title
        )).firstMatch
    }

    /// Where a page opened from the drawer over the Inbox goes back to: Home at
    /// compact width, which the Inbox has no menu to skip, or the Inbox
    /// itself beside the list.
    static func drawerReturn(in app: XCUIApplication) -> XCUIElement {
        tabRoot(dock(in: app).waitForExistence(timeout: 5) ? "Chats" : "Inbox", in: app)
    }

    /// The Chats tab shows all chats or its Inbox: the chats that need the
    /// person and what's new. Neither is a tab of its own.
    static func chatsFilterIdentifier(_ title: String) -> String? {
        switch title {
        case "Chats": "aiden.chatsFilter.chats"
        case "Inbox": "aiden.chatsFilter.inbox"
        default: nil
        }
    }

    /// A segment of the Chats tab's All / Inbox filter, beside the list.
    static func chatsFilter(_ title: String, in app: XCUIApplication) -> XCUIElement {
        app.buttons[chatsFilterIdentifier(title) ?? title].firstMatch
    }

    /// Back from the Inbox to Home, at compact width.
    static func inboxBack(in app: XCUIApplication) -> XCUIElement {
        app.buttons["aiden.inbox.back"].firstMatch
    }

    /// The compact-width dock Aiden draws in place of the system tab bar.
    static func dock(in app: XCUIApplication) -> XCUIElement {
        app.descendants(matching: .any)["aiden.dock"].firstMatch
    }

    /// A tab in the dock, by its name. Found by identifier, since the Inbox's
    /// name carries how many chats need the person ("Inbox, 3 chats need you").
    static func dockTab(_ title: String, in app: XCUIApplication) -> XCUIElement {
        app.buttons["aiden.dock.\(title.lowercased())"].firstMatch
    }

    /// The tabs' bar along the bottom: the dock at compact width, else
    /// whatever system tab bar there is.
    static func bottomTabs(in app: XCUIApplication) -> XCUIElement {
        let dock = dock(in: app)
        return dock.exists ? dock : app.tabBars.firstMatch
    }

    /// A tab, in the dock, a system bottom bar or a sidebar. Before any of
    /// them shows, a button that will be the tab once it does.
    static func tab(_ title: String, in app: XCUIApplication) -> XCUIElement {
        let inDock = dockTab(title, in: app)
        if inDock.exists { return inDock }
        let inBar = app.tabBars.buttons[title].firstMatch
        if inBar.exists { return inBar }
        let inSidebar = sidebarRow(title, in: app)
        if inSidebar.exists { return inSidebar }
        return app.buttons.matching(NSPredicate(
            format: "identifier == %@ OR label == %@", "aiden.dock.\(title.lowercased())", title
        )).firstMatch
    }

    /// A tab's row in the list a regular-width window shows the tabs in.
    static func sidebarRow(_ title: String, in app: XCUIApplication) -> XCUIElement {
        // A row with a badge reads "Inbox, 3".
        app.cells.matching(NSPredicate(format: "label == %@ OR label BEGINSWITH %@", title, "\(title), ")).firstMatch
    }

    /// The window the app draws in. An iPad's first window can keep the size the
    /// scene started at, so it says nothing about the size on screen.
    static func window(of app: XCUIApplication) -> XCUIElement {
        app.windows.allElementsBoundByIndex.last ?? app.windows.firstMatch
    }

    /// Taps beside an open popover, inside the window: low on the leading
    /// edge, where no popover reaches. A popover hung from a closed iPhone
    /// Duo's side rail runs down most of the window, over the middle.
    static func tapOutsidePopover(in app: XCUIApplication) {
        window(of: app).coordinate(withNormalizedOffset: CGVector(dx: 0.04, dy: 0.96)).tap()
    }

    /// The pill over an open new-chat composer that names the folder the chat
    /// starts in.
    static func newChatFolder(in app: XCUIApplication) -> XCUIElement {
        app.buttons["home.composer.environment"].firstMatch
    }

    /// An item of a pill's open menu, by the start of its name.
    static func menuItem(_ name: String, in app: XCUIApplication) -> XCUIElement {
        app.collectionViews.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", name)).firstMatch
    }

    /// Picks a folder from the pill's menu and waits for the pill to name it.
    static func chooseNewChatFolder(_ name: String, in app: XCUIApplication, file: StaticString = #filePath, line: UInt = #line) {
        let folder = newChatFolder(in: app)
        XCTAssertTrue(folder.waitForExistence(timeout: 5), "No folder pill", file: file, line: line)
        folder.tap()
        let item = menuItem(name, in: app)
        XCTAssertTrue(item.waitForExistence(timeout: 5), "The folder menu doesn't offer \(name)", file: file, line: line)
        item.tap()
        let named = XCTNSPredicateExpectation(predicate: NSPredicate(format: "value BEGINSWITH %@", name), object: folder)
        XCTAssertEqual(XCTWaiter.wait(for: [named], timeout: 5), .completed, "The pill doesn't name \(name)", file: file, line: line)
    }

    /// In an open New chat sheet: picks the workspace and opens an empty chat there.
    static func startNewChat(inWorkspace name: String, in app: XCUIApplication, file: StaticString = #filePath, line: UInt = #line) {
        let start = app.buttons["newchat.start"]
        XCTAssertTrue(start.waitForExistence(timeout: 5), "New chat did not open", file: file, line: line)
        chooseNewChatFolder(name, in: app, file: file, line: line)
        start.tap()
    }

    /// Closes the New chat sheet with Cancel.
    static func cancelNewChat(in app: XCUIApplication, file: StaticString = #filePath, line: UInt = #line) {
        let cancel = app.buttons["newchat.cancel"]
        XCTAssertTrue(cancel.waitForExistence(timeout: 5), "New chat has no Cancel", file: file, line: line)
        cancel.tap()
        let gone = NSPredicate(format: "exists == false")
        let closed = XCTNSPredicateExpectation(predicate: gone, object: app.buttons["newchat.start"])
        XCTAssertEqual(XCTWaiter.wait(for: [closed], timeout: 5), .completed, "New chat didn't close", file: file, line: line)
    }

    /// Drags a bottom corner of the window to `x`, as a person resizes one.
    private static func dragCorner(of app: XCUIApplication, left: Bool, toX x: CGFloat) {
        let frame = window(of: app).frame
        let screen = XCUIApplication(bundleIdentifier: "com.apple.springboard")
            .coordinate(withNormalizedOffset: .zero)
        let y = frame.maxY - 6
        let corner = screen.withOffset(CGVector(dx: left ? frame.minX + 6 : frame.maxX - 6, dy: y))
        corner.press(forDuration: 0.6, thenDragTo: screen.withOffset(CGVector(dx: x, dy: y)))
        Thread.sleep(forTimeInterval: 2)
    }

    /// Makes the window narrow enough for compact width. Skips when it can't, so a
    /// simulator without resizable windows says so instead of passing. The system
    /// keeps a window's size between launches.
    static func narrowTheWindow(of app: XCUIApplication) throws {
        guard window(of: app).frame.width > compactWidth else { return }
        dragCorner(of: app, left: false, toX: window(of: app).frame.minX + 320)
        guard window(of: app).frame.width <= compactWidth else {
            throw XCTSkip("This simulator's windows do not resize")
        }
    }

    /// Makes the window wide enough for regular width, the other way round.
    static func widenTheWindow(of app: XCUIApplication) throws {
        let screenWidth = XCUIApplication(bundleIdentifier: "com.apple.springboard").frame.width
        if window(of: app).frame.width <= compactWidth {
            dragCorner(of: app, left: false, toX: screenWidth - 1)
        }
        if window(of: app).frame.width < screenWidth - 1 {
            dragCorner(of: app, left: true, toX: 1)
        }
        if window(of: app).frame.width < screenWidth - 1 {
            dragCorner(of: app, left: false, toX: screenWidth - 1)
        }
        guard window(of: app).frame.width > compactWidth else {
            throw XCTSkip("This simulator's windows do not resize")
        }
    }

    static let compactWidth: CGFloat = 500

    /// The running chats, above the tab bar or as the Inbox's first row.
    static func runningAccessory(in app: XCUIApplication) -> XCUIElement {
        app.buttons["aiden.running-accessory"].firstMatch
    }

    static func catchUpRow(in app: XCUIApplication) -> XCUIElement {
        app.buttons["aiden.catch-up"].firstMatch
    }

    /// Search's field, on the page the drawer's search entry opens. Only
    /// that page has one.
    static func drawerSearchField(in app: XCUIApplication) -> XCUIElement {
        app.textFields["Search chats and Bots"].firstMatch
    }

    /// The drawer's search entry, which opens the Search page.
    static func drawerSearchEntry(in app: XCUIApplication) -> XCUIElement {
        app.buttons["aiden.drawer.search"].firstMatch
    }

    /// Opens the drawer from the showing tab's menu button, which sits in the
    /// list's bar. A chat chosen in a list laid over the detail (an iPad in
    /// portrait) put the list away, and the detail's column toggle brings it
    /// back. An open sidebar over the page takes the first tap, so a tap that
    /// doesn't open the drawer is tried once more. At compact width the Inbox
    /// has Back where Home has the menu, so the drawer opens from Home.
    @discardableResult
    static func openDrawer(in app: XCUIApplication) -> Bool {
        let close = app.buttons["Close menu"].firstMatch
        if close.exists { return true }
        let back = inboxBack(in: app)
        if back.exists, back.isHittable { back.tap() }
        let menu = app.buttons["Open menu"].firstMatch
        let showList = app.buttons["Show Sidebar"].firstMatch
        if !menu.waitForExistence(timeout: 3), showList.exists { showList.tap() }
        guard menu.waitForExistence(timeout: 10) else { return false }
        for _ in 0..<2 {
            menu.tap()
            if close.waitForExistence(timeout: 2) { return true }
        }
        return close.exists
    }

    /// Closes the drawer if it's open.
    static func closeDrawer(in app: XCUIApplication) {
        // The Search page lies over the drawer; Back returns to it.
        let back = app.buttons["aiden.search.back"].firstMatch
        if back.exists, back.isHittable {
            back.tap()
            _ = back.waitForNonExistence(timeout: 3)
        }
        let close = app.buttons["Close menu"].firstMatch
        guard close.exists else { return }
        close.tap()
        _ = close.waitForNonExistence(timeout: 3)
    }

    /// Opens a tab at its root. With its list already showing it does nothing:
    /// a tap there opens the dock's recents instead. Chats and Inbox open the
    /// Chats tab, then that side of its filter beside the list; at compact
    /// width the Inbox is a page over Home, which the drawer always leads to.
    static func openArea(_ title: String, in app: XCUIApplication) {
        closeDrawer(in: app)
        let isChats = chatsFilterIdentifier(title) != nil
        let tab = tab(isChats ? "Chats" : title, in: app)
        guard tab.waitForExistence(timeout: 10) else { return }
        guard tab.identifier.hasPrefix("aiden.dock.") else {
            tab.tap()
            guard isChats else { return }
            let filter = chatsFilter(title, in: app)
            if filter.waitForExistence(timeout: 10), !filter.isSelected { filter.tap() }
            return
        }
        guard isChats else {
            if !(tab.isSelected && tabRoot(title, in: app).exists) { tab.tap() }
            return
        }
        let back = inboxBack(in: app)
        if title == "Inbox", tab.isSelected, back.exists { return }
        if !tab.isSelected || !(homeRoot(in: app).exists || back.exists) { tab.tap() }
        if title == "Chats" {
            if back.waitForExistence(timeout: 1) { back.tap() }
        } else if !back.waitForExistence(timeout: 1), openDrawer(in: app) {
            app.buttons["aiden.drawer.inbox"].firstMatch.tap()
            _ = back.waitForExistence(timeout: 5)
        }
    }

    /// Opens Workspaces and returns its New chat button. A tab tap that lands
    /// while the app is still settling after launch can be lost, so the tab is
    /// tried once more before the test fails. The failure names what was on
    /// screen and keeps a screenshot and the element tree in the `.xcresult`.
    static func newChatButton(
        in app: XCUIApplication,
        testCase: XCTestCase,
        timeout: TimeInterval = 15,
        file: StaticString = #filePath,
        line: UInt = #line
    ) -> XCUIElement {
        // On a Duo the page's header carries compose rather than the navigation bar.
        let compose = app.buttons["New chat"].firstMatch
        // Chats' header has a New chat button too, so compose only counts
        // once Workspaces is the chosen tab or its root is showing.
        func workspacesCompose(within seconds: TimeInterval) -> Bool {
            let deadline = Date().addingTimeInterval(seconds)
            repeat {
                let onWorkspaces = tab("Workspaces", in: app).isSelected || tabRoot("Workspaces", in: app).exists
                if onWorkspaces, compose.exists { return true }
                RunLoop.current.run(until: Date().addingTimeInterval(0.25))
            } while Date() < deadline
            return false
        }
        openArea("Workspaces", in: app)
        if workspacesCompose(within: timeout) { return compose }
        openArea("Workspaces", in: app)
        if workspacesCompose(within: 5) { return compose }
        capture("no-new-chat-button", in: testCase)
        let tree = XCTAttachment(string: app.debugDescription)
        tree.name = "no-new-chat-button-tree"
        tree.lifetime = .keepAlways
        testCase.add(tree)
        XCTFail("No New chat button after opening Workspaces twice: \(screenState(of: app))", file: file, line: line)
        return compose
    }

    /// A one-line account of the screen, for failure messages.
    static func screenState(of app: XCUIApplication) -> String {
        let running = switch app.state {
        case .runningForeground: "in the foreground"
        case .runningBackground, .runningBackgroundSuspended: "in the background"
        case .notRunning: "not running"
        default: "in an unknown state"
        }
        let workspaces = tab("Workspaces", in: app)
        let tabState = workspaces.exists
            ? "Workspaces tab \(workspaces.isSelected ? "selected" : "not selected")"
            : "no Workspaces tab"
        let bars = app.navigationBars.allElementsBoundByIndex.map(\.identifier).filter { !$0.isEmpty }
        let drawer = app.buttons["Close menu"].exists ? "drawer open" : "drawer closed"
        let alert = XCUIApplication(bundleIdentifier: "com.apple.springboard").alerts.firstMatch
        let alertState = alert.exists ? "system alert \"\(alert.label)\"" : "no system alert"
        return [
            "app \(running)",
            tabState,
            tabRoot("Workspaces", in: app).exists ? "at the Workspaces root" : "not at the Workspaces root",
            bars.isEmpty ? "no navigation bars" : "navigation bars \(bars)",
            drawer,
            alertState,
        ].joined(separator: "; ")
    }

    /// The recents the dock's chosen tab opens when it's tapped again.
    static func dockRecents(in app: XCUIApplication) -> XCUIElement {
        app.descendants(matching: .any)["aiden.dockRecents"].firstMatch
    }

    /// Attaches a screenshot of the whole screen. It stays in the `.xcresult`
    /// whether the test passes or fails.
    static func capture(_ name: String, in testCase: XCTestCase) {
        let attachment = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        attachment.name = name
        attachment.lifetime = .keepAlways
        testCase.add(attachment)
    }

    /// `capture`, and when the runner has `AIDEN_SCREENSHOT_DIR=<folder>` also
    /// the PNG in that folder. Set it as `TEST_RUNNER_AIDEN_SCREENSHOT_DIR` on
    /// the `xcodebuild` command line; xcodebuild drops the prefix on the way
    /// to the runner.
    static func keepScreenshot(_ name: String, in testCase: XCTestCase) {
        capture(name, in: testCase)
        if let folder = ProcessInfo.processInfo.environment["AIDEN_SCREENSHOT_DIR"], !folder.isEmpty {
            let url = URL(fileURLWithPath: folder).appendingPathComponent("\(name).png")
            try? XCUIScreen.main.screenshot().pngRepresentation.write(to: url)
        }
    }
}
