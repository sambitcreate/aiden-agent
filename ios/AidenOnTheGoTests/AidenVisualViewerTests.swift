import Foundation
import WebKit
import XCTest
@testable import AidenOnTheGo

/// Revision 35 (`chat-visual-viewer-v1`): the viewer's message channel, its
/// navigation lock, the offline copy and the host feature gate.
final class AidenVisualViewerTests: XCTestCase {
    private var root: URL!

    override func setUp() {
        super.setUp()
        root = FileManager.default.temporaryDirectory.appending(path: "aiden-visual-viewer-\(UUID())")
    }

    override func tearDown() {
        try? FileManager.default.removeItem(at: root)
        super.tearDown()
    }

    // MARK: Messages

    func testViewerAcceptsTheThreeMessageTypes() {
        XCTAssertEqual(AidenVisualViewerMessage.parse(["type": "ready"]), .ready)
        XCTAssertEqual(
            AidenVisualViewerMessage.parse(["type": "prompt", "text": "  Break Q3 down by month\n"]),
            .prompt("Break Q3 down by month")
        )
        XCTAssertEqual(
            AidenVisualViewerMessage.parse(["type": "openUrl", "url": "https://example.com/report?q=1#top"]),
            .openURL(URL(string: "https://example.com/report?q=1#top")!)
        )
        // A bridged JavaScript object arrives as an NSDictionary.
        let bridged: NSDictionary = ["type": "prompt", "text": "Compare regions"]
        XCTAssertEqual(AidenVisualViewerMessage.parse(bridged), .prompt("Compare regions"))
    }

    func testViewerIgnoresUnknownAndMalformedMessages() {
        let ignored: [Any] = [
            "ready",
            ["kind": "ready"] as [String: Any],
            ["type": "READY"] as [String: Any],
            ["type": "sendPrompt", "text": "Hi"] as [String: Any],
            ["type": "navigate", "url": "https://example.com"] as [String: Any],
            ["type": "prompt"] as [String: Any],
            ["type": "prompt", "text": 42] as [String: Any],
            ["type": "prompt", "text": ["Hi"]] as [String: Any],
            ["type": "prompt", "text": " \n\t "] as [String: Any],
            ["type": "prompt", "text": String(repeating: "a", count: 2_001)] as [String: Any],
            ["type": "openUrl"] as [String: Any],
            ["type": "openUrl", "url": 7] as [String: Any],
            ["type": 1] as [String: Any],
        ]
        for message in ignored {
            XCTAssertNil(AidenVisualViewerMessage.parse(message), "\(message)")
        }
        // The page's own 2,000-character bound is accepted as is.
        let longest = String(repeating: "a", count: 2_000)
        XCTAssertEqual(AidenVisualViewerMessage.parse(["type": "prompt", "text": longest]), .prompt(longest))
    }

    func testOnlyHttpsLinksWithoutCredentialsCanBeOffered() {
        let refused = [
            "http://example.com",
            "javascript:alert(1)",
            "file:///etc/hosts",
            "data:text/html,<p>hi</p>",
            "aiden-otg://chat/1",
            "about:blank",
            "https://user@example.com/",
            "https://user:secret@example.com/",
            "https:///no-host",
            "/relative/path",
            "https://example.com/ spaced",
            "https://example.com/\u{202e}",
            "https://example.com/" + String(repeating: "a", count: 2_048),
            "",
        ]
        for raw in refused {
            XCTAssertNil(AidenVisualViewerMessage.parse(["type": "openUrl", "url": raw]), raw)
        }
        XCTAssertNotNil(AidenVisualViewerMessage.externalURL("HTTPS://Example.com/a"), "The scheme is case-insensitive.")
    }

    func testConfirmedPromptFollowsTheExistingDraft() {
        XCTAssertEqual(AidenVisualViewerMessage.draft(appending: "Show Q3", to: ""), "Show Q3")
        XCTAssertEqual(AidenVisualViewerMessage.draft(appending: "Show Q3", to: " \n"), "Show Q3")
        XCTAssertEqual(
            AidenVisualViewerMessage.draft(appending: "Show Q3", to: "Compare regions\n\n"),
            "Compare regions\n\nShow Q3"
        )
    }

    // MARK: Navigation

    func testOnlyTheViewersOwnDocumentAndItsFramesMayLoad() {
        var policy = AidenVisualNavigationPolicy()
        let blank = URL(string: "about:blank")!
        let srcdoc = URL(string: "about:srcdoc")!

        XCTAssertFalse(policy.allows(url: URL(string: "https://example.com")!, targetIsMainFrame: true))
        XCTAssertTrue(policy.allows(url: blank, targetIsMainFrame: true), "The loadHTMLString document")
        XCTAssertFalse(policy.allows(url: blank, targetIsMainFrame: true), "A second top-level load is refused")
        XCTAssertTrue(policy.allows(url: srcdoc, targetIsMainFrame: false), "The visual's sandboxed frame")
        XCTAssertTrue(policy.allows(url: blank, targetIsMainFrame: false))
        XCTAssertFalse(policy.allows(url: URL(string: "https://example.com")!, targetIsMainFrame: false))
        XCTAssertFalse(policy.allows(url: URL(string: "data:text/html,hi")!, targetIsMainFrame: false))
        XCTAssertFalse(policy.allows(url: srcdoc, targetIsMainFrame: true))
        XCTAssertFalse(policy.allows(url: srcdoc, targetIsMainFrame: nil), "New windows are refused")
        XCTAssertFalse(policy.allows(url: nil, targetIsMainFrame: false))
    }

    // MARK: Crash recovery

    func testWebContentFailsOnACrashLoopUntilANewDocumentLoads() {
        var recovery = AidenWebContentRecovery()
        let start = Date(timeIntervalSinceReferenceDate: 1_000)

        XCTAssertEqual(recovery.processDidTerminate(at: start), .reload, "The first crash redraws the page")
        XCTAssertEqual(
            recovery.processDidTerminate(at: start.addingTimeInterval(2)), .fail,
            "A page that crashes again right after its reload stops retrying"
        )
        XCTAssertEqual(
            recovery.processDidTerminate(at: start.addingTimeInterval(4)), .fail,
            "It keeps failing while the crashes stay close together"
        )

        recovery.newDocument()
        XCTAssertEqual(
            recovery.processDidTerminate(at: start.addingTimeInterval(5)), .reload,
            "A new document is not judged by the old one's crashes"
        )
        XCTAssertEqual(recovery.processDidTerminate(at: start.addingTimeInterval(6)), .fail)
    }

    func testWebContentReloadsEveryReclaimThatIsFarApart() {
        var recovery = AidenWebContentRecovery()
        let start = Date(timeIntervalSinceReferenceDate: 1_000)

        // iOS reclaims a backgrounded app's content process again and
        // again over a session; each one must redraw silently.
        XCTAssertEqual(recovery.processDidTerminate(at: start), .reload)
        XCTAssertEqual(recovery.processDidTerminate(at: start.addingTimeInterval(5 * 60)), .reload)
        XCTAssertEqual(recovery.processDidTerminate(at: start.addingTimeInterval(20 * 60)), .reload)

        // Two terminations close together after a long quiet spell are a loop.
        XCTAssertEqual(recovery.processDidTerminate(at: start.addingTimeInterval(20 * 60 + 3)), .fail)
        // The window is measured from the last reload, so once it has
        // passed the page gets another chance.
        XCTAssertEqual(recovery.processDidTerminate(at: start.addingTimeInterval(20 * 60 + 16)), .reload)
    }

    // MARK: Offline copy

    func testCachedCopyIsKeptPerHostDeviceChatVisualSchemeAndTheme() async {
        let cache = AidenVisualDocumentCache(root: root)
        let key = makeKey(visualId: "visual-1")
        let stored = await cache.store("<p>Revenue</p>", for: key)
        XCTAssertTrue(stored)

        // A fresh cache over the same folder finds it under the same key.
        let reopened = AidenVisualDocumentCache(root: root)
        let reloaded = await reopened.load(makeKey(visualId: "visual-1"))
        XCTAssertEqual(reloaded, "<p>Revenue</p>")

        let neighbours = [
            makeKey(instanceId: "instance-2", visualId: "visual-1"),
            makeKey(deviceId: "device-2", visualId: "visual-1"),
            makeKey(chatId: "chat-2", visualId: "visual-1"),
            makeKey(visualId: "visual-2"),
            makeKey(visualId: "visual-1", scheme: .dark),
            makeKey(visualId: "visual-1", theme: .berry),
            // Joined parts never collide by moving characters between ids.
            makeKey(chatId: "chat-1v", visualId: "isual-1"),
        ]
        for neighbour in neighbours {
            let found = await reopened.load(neighbour)
            XCTAssertNil(found, "\(neighbour)")
            XCTAssertNotEqual(neighbour.fileName, key.fileName)
        }
        XCTAssertFalse(key.fileName.contains("visual-1"), "No id reaches the file system.")
        XCTAssertFalse(key.fileName.contains("chat-1"))
    }

    func testLeastRecentlyUsedCopiesAreEvictedFirst() async {
        let clock = AidenVisualTestClock()
        let cache = AidenVisualDocumentCache(root: root, maximumFiles: 3, now: { clock.tick() })
        for id in ["a", "b", "c"] {
            await cache.store("<p>\(id)</p>", for: makeKey(visualId: id))
        }
        // Opening `a` makes `b` the least recently used.
        let opened = await cache.load(makeKey(visualId: "a"))
        XCTAssertEqual(opened, "<p>a</p>")
        await cache.store("<p>d</p>", for: makeKey(visualId: "d"))

        let b = await cache.load(makeKey(visualId: "b"))
        XCTAssertNil(b)
        for id in ["a", "c", "d"] {
            let kept = await cache.load(makeKey(visualId: id))
            XCTAssertEqual(kept, "<p>\(id)</p>")
        }
    }

    func testByteBudgetEvictsAcrossHostsButKeepsTheNewestCopy() async {
        let clock = AidenVisualTestClock()
        let cache = AidenVisualDocumentCache(root: root, maximumFiles: 20, maximumBytes: 250, now: { clock.tick() })
        let hundred = String(repeating: "x", count: 100)
        await cache.store(hundred, for: makeKey(instanceId: "instance-1", visualId: "old"))
        await cache.store(hundred, for: makeKey(instanceId: "instance-2", visualId: "middle"))
        await cache.store(hundred, for: makeKey(instanceId: "instance-1", visualId: "new"))

        let old = await cache.load(makeKey(instanceId: "instance-1", visualId: "old"))
        let middle = await cache.load(makeKey(instanceId: "instance-2", visualId: "middle"))
        let new = await cache.load(makeKey(instanceId: "instance-1", visualId: "new"))
        XCTAssertNil(old)
        XCTAssertEqual(middle, hundred)
        XCTAssertEqual(new, hundred)

        let tooLarge = await cache.store(String(repeating: "y", count: 251), for: makeKey(visualId: "huge"))
        XCTAssertFalse(tooLarge, "A document larger than the whole budget is not kept.")
    }

    func testPurgeForgetsOnlyThatMacsCopies() async {
        let cache = AidenVisualDocumentCache(root: root)
        await cache.store("<p>1</p>", for: makeKey(instanceId: "instance-1", visualId: "v"))
        await cache.store("<p>2</p>", for: makeKey(instanceId: "instance-2", visualId: "v"))
        await cache.purge(instanceId: "instance-1")
        let purged = await cache.load(makeKey(instanceId: "instance-1", visualId: "v"))
        let kept = await cache.load(makeKey(instanceId: "instance-2", visualId: "v"))
        XCTAssertNil(purged)
        XCTAssertEqual(kept, "<p>2</p>")
    }

    func testOnlyAnUnreachableOrFailingMacFallsBackToTheCachedCopy() throws {
        XCTAssertTrue(AidenVisualDocumentLoad.fallsBackToCache(after: URLError(.notConnectedToInternet)))
        XCTAssertTrue(AidenVisualDocumentLoad.fallsBackToCache(after: URLError(.timedOut)))
        XCTAssertTrue(AidenVisualDocumentLoad.fallsBackToCache(after: AidenRemoteClientError.unexpectedStatus(502)))
        XCTAssertTrue(AidenVisualDocumentLoad.fallsBackToCache(after: try serverError(503, code: "internal_error")))

        XCTAssertFalse(AidenVisualDocumentLoad.fallsBackToCache(after: try serverError(404, code: "not_found")))
        XCTAssertFalse(AidenVisualDocumentLoad.fallsBackToCache(after: try serverError(400, code: "invalid_request")))
        XCTAssertFalse(AidenVisualDocumentLoad.fallsBackToCache(after: AidenRemoteClientError.invalidResponse))
        XCTAssertFalse(AidenVisualDocumentLoad.fallsBackToCache(after: AidenRemoteClientError.missingCredential))
        XCTAssertFalse(AidenVisualDocumentLoad.fallsBackToCache(after: CancellationError()))

        XCTAssertNotEqual(
            AidenVisualDocumentLoad.failureMessage(for: try serverError(404, code: "not_found")),
            AidenVisualDocumentLoad.failureMessage(for: URLError(.notConnectedToInternet)),
            "A visual gone from the Mac reads differently from a Mac that can't be reached."
        )
    }

    // MARK: Feature gate

    func testServerAnnouncesTheViewerOnlyWithItsToken() throws {
        let announcing = try decodeServer(features: ["chat-visuals-v1", "chat-visual-viewer-v1"])
        XCTAssertTrue(announcing.supportsChatVisualViewer)
        let older = try decodeServer(features: ["chat-visuals-v1"])
        XCTAssertFalse(older.supportsChatVisualViewer)
        let legacy = try decodeServer(features: nil)
        XCTAssertFalse(legacy.supportsChatVisualViewer)
    }

    func testTapOpensTheViewerOnlyWhenTheMacAnnouncesIt() {
        XCTAssertEqual(AidenVisualRowAction.resolve(viewerAvailable: true, hasSnapshot: true), .openInteractive)
        XCTAssertEqual(AidenVisualRowAction.resolve(viewerAvailable: true, hasSnapshot: false), .openInteractive)
        XCTAssertEqual(AidenVisualRowAction.resolve(viewerAvailable: false, hasSnapshot: true), .viewImage)
        XCTAssertEqual(AidenVisualRowAction.resolve(viewerAvailable: false, hasSnapshot: false), .textOnly)
    }

    // MARK: Inline live visuals

    func testViewerReportsItsHeightAsAPositiveNumber() {
        XCTAssertEqual(AidenVisualViewerMessage.parse(["type": "resize", "height": 412]), .resize(412))
        XCTAssertEqual(AidenVisualViewerMessage.parse(["type": "resize", "height": 96.5]), .resize(96.5))
        let ignored: [[String: Any]] = [
            ["type": "resize"],
            ["type": "resize", "height": "412"],
            ["type": "resize", "height": true],
            ["type": "resize", "height": 0],
            ["type": "resize", "height": -20],
            ["type": "resize", "height": Double.infinity],
            ["type": "resize", "height": 2_000_000],
        ]
        for message in ignored {
            XCTAssertNil(AidenVisualViewerMessage.parse(message), "\(message)")
        }
    }

    func testInlineHeightStaysWithinTheDesktopsBounds() {
        XCTAssertEqual(AidenInlineVisualHeight.clamp(10), 64)
        XCTAssertEqual(AidenInlineVisualHeight.clamp(300.2), 301)
        XCTAssertEqual(AidenInlineVisualHeight.clamp(20_000), 1_600)
        XCTAssertNil(AidenInlineVisualHeight.clamp(.nan))
    }

    func testRowGoesLiveOnlyOnceThePageHasDrawnAndReportedItsHeight() {
        var state = AidenInlineVisualState()
        state.beginLoading()
        state.documentLoaded()
        XCTAssertEqual(state.phase, .rendering)
        state.receive(.resize(2_400))
        XCTAssertFalse(state.isLive, "A height alone keeps the snapshot until the page has drawn.")
        state.receive(.ready)
        XCTAssertTrue(state.isLive)
        XCTAssertEqual(state.height, 1_600)
        state.receive(.resize(320))
        XCTAssertEqual(state.height, 320, "A live page keeps resizing its row.")

        // Letting the page go keeps its height, so the snapshot holds the row's size.
        state.release()
        XCTAssertEqual(state.phase, .idle)
        XCTAssertTrue(state.hasBeenLive)
        XCTAssertEqual(state.height, 320)
    }

    func testAPageFromAnOlderMacThatReportsNoHeightKeepsTheSnapshot() {
        var state = AidenInlineVisualState()
        state.beginLoading()
        state.documentLoaded()
        state.receive(.ready)
        XCTAssertEqual(state.phase, .unavailable)
        XCTAssertTrue(state.reportsNoHeight)
        // Unavailable is final for this state, which the screen's slots keep
        // across row rebuilds: a later slot doesn't try again.
        state.release()
        state.beginLoading()
        XCTAssertEqual(state.phase, .unavailable)
    }

    func testAQuietPageIsShownIfItReportedAHeightAndGivenUpOtherwise() {
        var sized = AidenInlineVisualState()
        sized.beginLoading()
        sized.documentLoaded()
        sized.receive(.resize(200))
        sized.renderTimedOut()
        XCTAssertTrue(sized.isLive)

        var silent = AidenInlineVisualState()
        silent.beginLoading()
        silent.documentLoaded()
        silent.renderTimedOut()
        XCTAssertEqual(silent.phase, .unavailable)

        var failed = AidenInlineVisualState()
        failed.beginLoading()
        failed.documentFailed()
        XCTAssertFalse(failed.isAvailable)
    }

    func testAHeightBeforeThePageLoadsIsIgnored() {
        var state = AidenInlineVisualState()
        state.receive(.resize(500))
        state.beginLoading()
        state.receive(.resize(500))
        XCTAssertNil(state.height)
        state.documentLoaded()
        state.receive(.ready)
        XCTAssertEqual(state.phase, .unavailable, "Only a height from this page counts.")
    }

    func testAtMostTwoRowsHoldALiveVisual() {
        var budget = AidenLiveVisualBudget()
        budget.setVisible("a", true)
        budget.setVisible("b", true)
        budget.setVisible("c", true)
        XCTAssertTrue(budget.holdsSlot("a"))
        XCTAssertTrue(budget.holdsSlot("b"))
        XCTAssertFalse(budget.holdsSlot("c"), "Two on-screen holders keep their slots; the third waits.")
        XCTAssertEqual(budget.waiting, ["c"])

        // A holder scrolling away hands its slot to the row waiting on screen.
        budget.setVisible("a", false)
        XCTAssertFalse(budget.holdsSlot("a"))
        XCTAssertTrue(budget.holdsSlot("c"))
        XCTAssertEqual(budget.holders.count, 2)
    }

    func testAnOffScreenHolderKeepsItsPageUntilAVisibleRowNeedsTheSlot() {
        var budget = AidenLiveVisualBudget()
        budget.setVisible("a", true)
        budget.setVisible("b", true)
        budget.setVisible("a", false)
        XCTAssertTrue(budget.holdsSlot("a"), "Nothing waits, so scrolling back redraws nothing.")
        budget.setVisible("a", true)
        XCTAssertTrue(budget.holdsSlot("a"))

        // The least recently seen off-screen holder gives way first.
        budget.setVisible("b", false)
        budget.setVisible("a", false)
        budget.setVisible("c", true)
        XCTAssertFalse(budget.holdsSlot("b"))
        XCTAssertTrue(budget.holdsSlot("a"))
        XCTAssertTrue(budget.holdsSlot("c"))
    }

    func testARowLeavingTheTranscriptFreesItsSlotForAWaitingRow() {
        var budget = AidenLiveVisualBudget(capacity: 1)
        budget.setVisible("a", true)
        budget.setVisible("b", true)
        XCTAssertFalse(budget.holdsSlot("b"))
        budget.remove("a")
        XCTAssertTrue(budget.holdsSlot("b"))
        budget.remove("b")
        XCTAssertTrue(budget.holders.isEmpty)
        XCTAssertTrue(budget.waiting.isEmpty)
        // A removed row that comes back on screen asks again.
        budget.setVisible("a", true)
        XCTAssertTrue(budget.holdsSlot("a"))
    }

    @MainActor
    func testARebuiltRowKeepsItsLiveHeightAndAFailedRowStaysOnItsSnapshot() {
        let slots = AidenLiveVisualSlots(hostKey: { "mac" }, hostMemory: AidenLiveVisualHostMemory())
        slots.updateState("a") {
            $0.beginLoading()
            $0.documentLoaded()
            $0.receive(.resize(420))
            $0.receive(.ready)
        }
        slots.updateState("b") {
            $0.beginLoading()
            $0.documentFailed()
        }
        // A lazy transcript drops the rows and builds them again: they read
        // their state back from the screen's slots.
        XCTAssertTrue(slots.state("a").isLive)
        XCTAssertEqual(slots.state("a").height, 420)
        XCTAssertFalse(slots.state("b").isAvailable)
        XCTAssertEqual(slots.state("c"), AidenInlineVisualState())
    }

    @MainActor
    func testOneHeightlessPageFromTheMacMakesEveryRowOnThatBuildSkipTheLiveView() {
        let memory = AidenLiveVisualHostMemory()
        var build = "mac\u{1f}0.72.0"
        let chat = AidenLiveVisualSlots(hostKey: { build }, hostMemory: memory)
        // A page from the offline cache may predate the Mac's update: it
        // gives up its own row only.
        chat.updateState("cached", fromFreshDocument: false) {
            $0.beginLoading()
            $0.documentLoaded()
            $0.receive(.ready)
        }
        XCTAssertFalse(chat.state("cached").isAvailable)
        XCTAssertTrue(chat.state("b").isAvailable)

        chat.updateState("a", fromFreshDocument: true) {
            $0.beginLoading()
            $0.documentLoaded()
            $0.receive(.ready)
        }
        XCTAssertFalse(chat.state("b").isAvailable, "Another visual on the same Mac doesn't fetch its page.")
        let otherChat = AidenLiveVisualSlots(hostKey: { build }, hostMemory: memory)
        XCTAssertFalse(otherChat.state("z").isAvailable, "Nor does a visual in another chat on that Mac.")
        build = "mac\u{1f}0.74.0"
        XCTAssertTrue(chat.state("b").isAvailable, "The updated Mac is tried again.")
    }

    func testInlinePromptsAndLinksCountOnlyRightAfterATouch() {
        var gate = AidenInlineVisualGate()
        let start = ContinuousClock.Instant.now
        XCTAssertFalse(gate.admitsAction(at: start), "A page nobody touched can't ask.")
        gate.touched(at: start)
        XCTAssertTrue(gate.admitsAction(at: start.advanced(by: .milliseconds(900))))
        XCTAssertFalse(gate.admitsAction(at: start.advanced(by: .milliseconds(1_100))))
    }

    func testHeightsThatMoveLessThanAPointAreDropped() {
        var gate = AidenInlineVisualGate()
        XCTAssertEqual(gate.height(300), 300)
        XCTAssertNil(gate.height(300.6))
        XCTAssertEqual(gate.height(301.2), 301.2)
        XCTAssertEqual(gate.height(120), 120)
        // A new page's first height always counts, even the same one.
        gate.newDocument()
        XCTAssertEqual(gate.height(120), 120)
    }

    /// A real inline web view: the page asks for a prompt as it loads and
    /// reports a burst of heights; only the settled height and `ready` get
    /// through until the person touches it.
    @MainActor
    func testAnInlinePageCannotPromptWithoutATouchAndItsHeightsArriveCoalesced() async throws {
        var received: [AidenVisualViewerMessage] = []
        let coordinator = AidenVisualWebViewCoordinator(
            isInline: true,
            onMessage: { received.append($0) },
            onProcessFailure: {}
        )
        let webView = AidenVisualWebView.makeWebView(coordinator: coordinator)
        let html = """
        <!doctype html><html><body><script>
        const post = (m) => window.webkit.messageHandlers.aidenVisual.postMessage(m);
        post({ type: "prompt", text: "Sent by itself" });
        post({ type: "openUrl", url: "https://example.com/" });
        for (let h = 100; h <= 400; h += 10) post({ type: "resize", height: h });
        post({ type: "resize", height: 400.4 });
        post({ type: "ready" });
        </script></body></html>
        """
        coordinator.load(html, documentID: 1, in: webView)
        try await waitUntil { received.contains(.ready) }
        let heights = received.compactMap { message -> CGFloat? in
            if case .resize(let height) = message { return height }
            return nil
        }
        XCTAssertFalse(received.contains(.prompt("Sent by itself")))
        XCTAssertFalse(received.contains { if case .openURL = $0 { true } else { false } })
        XCTAssertEqual(heights.last, 400.4)
        XCTAssertLessThan(heights.count, 5, "A burst of heights arrives as about one per frame.")
        XCTAssertEqual(received.last, .ready, "`ready` follows the height it settled on.")

        coordinator.recordTouch()
        // The script's value is `undefined`, which the async overload can't return.
        webView.evaluateJavaScript(
            #"window.webkit.messageHandlers.aidenVisual.postMessage({ type: "prompt", text: "After a tap" })"#,
            completionHandler: nil
        )
        try await waitUntil { received.contains(.prompt("After a tap")) }

        // The same page again (a theme change back and forth): its height,
        // equal to the last one, still arrives before `ready`. Inline, the
        // viewer's root can't scroll (else the page reports 999).
        received.removeAll()
        let again = """
        <!doctype html><html><body>
        <div id="root" style="overflow-y: auto; height: 20px"><div style="height: 400px"></div></div>
        <script>
        const locked = getComputedStyle(document.getElementById("root")).overflowY === "hidden";
        window.webkit.messageHandlers.aidenVisual.postMessage({ type: "resize", height: locked ? 400.4 : 999 });
        window.webkit.messageHandlers.aidenVisual.postMessage({ type: "ready" });
        </script></body></html>
        """
        coordinator.load(again, documentID: 2, in: webView)
        try await waitUntil { received.contains(.ready) }
        XCTAssertEqual(received, [.resize(400.4), .ready])
        coordinator.stopDelivering()
    }

    @MainActor
    private func waitUntil(_ condition: () -> Bool) async throws {
        let deadline = ContinuousClock.now.advanced(by: .seconds(10))
        while !condition() {
            guard ContinuousClock.now < deadline else {
                XCTFail("Timed out")
                return
            }
            try await Task.sleep(for: .milliseconds(20))
        }
    }

    @MainActor
    func testSlotsRememberTheLastFewPagesPerAppearance() {
        let slots = AidenLiveVisualSlots(
            hostKey: { "mac" }, hostMemory: AidenLiveVisualHostMemory(), capacity: 2, maximumDocuments: 2
        )
        let light = AidenVisualViewerAppearance(scheme: .light, theme: .aiden)
        let dark = AidenVisualViewerAppearance(scheme: .dark, theme: .aiden)
        func page(_ html: String) -> AidenLiveVisualSlots.Document { .init(html: html, isFresh: true) }
        slots.remember(page("<p>a</p>"), visualID: "a", appearance: light)
        XCTAssertNil(slots.document(visualID: "a", appearance: dark))
        slots.remember(page("<p>b</p>"), visualID: "b", appearance: light)
        XCTAssertEqual(slots.document(visualID: "a", appearance: light), page("<p>a</p>"))
        slots.remember(page("<p>c</p>"), visualID: "c", appearance: light)
        XCTAssertNil(slots.document(visualID: "b", appearance: light), "The least recently used page goes first.")
        XCTAssertEqual(slots.document(visualID: "a", appearance: light), page("<p>a</p>"))
    }

    // MARK: Helpers

    private func makeKey(
        instanceId: String = "instance-1",
        deviceId: String = "device-1",
        chatId: String = "chat-1",
        visualId: String,
        scheme: AidenVisualViewerScheme = .light,
        theme: AidenThemePresetID = .aiden
    ) -> AidenVisualDocumentCache.Key {
        AidenVisualDocumentCache.Key(
            instanceId: instanceId,
            deviceId: deviceId,
            chatId: chatId,
            visualId: visualId,
            appearance: AidenVisualViewerAppearance(scheme: scheme, theme: theme)
        )
    }

    private func serverError(_ status: Int, code: String) throws -> AidenRemoteClientError {
        let envelope = try AidenRemoteJSONDecoder.decode(
            AidenRemoteErrorEnvelope.self,
            from: Data(#"{"error":{"code":"\#(code)","message":"Failed","requestId":"request-1","retryable":false}}"#.utf8)
        )
        return .server(statusCode: status, body: envelope.error)
    }

    private func decodeServer(features: [String]?) throws -> AidenServer {
        var object: [String: Any] = [
            "protocolVersion": 1,
            "instanceId": "instance-1",
            "name": "Mac",
            "appVersion": "1.0",
            "capabilities": ["server:read", "chat:read"],
            "connectionMode": "lan",
            "serverTime": "2026-10-16T12:00:00Z",
        ]
        if let features { object["features"] = features }
        let data = try JSONSerialization.data(withJSONObject: object)
        return try AidenRemoteJSONDecoder.decode(AidenServer.self, from: data)
    }
}

/// A clock that moves one minute per reading, so least-recently-used order
/// never depends on file-system timestamp resolution.
private final class AidenVisualTestClock: @unchecked Sendable {
    private let lock = NSLock()
    private var current = Date(timeIntervalSince1970: 1_800_000_000)

    func tick() -> Date {
        lock.withLock {
            current = current.addingTimeInterval(60)
            return current
        }
    }
}
