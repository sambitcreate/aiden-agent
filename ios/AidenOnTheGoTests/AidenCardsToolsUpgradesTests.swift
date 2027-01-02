import Darwin
import SwiftUI
import XCTest
@testable import AidenOnTheGo

/// Behavioral coverage for request arrival guarding, question card collapse and
/// auto-advance, visibility-gated marks, hierarchical subagent trees, and the
/// live working/stopping anchor.
@MainActor
final class AidenCardsToolsUpgradesTests: XCTestCase {

    override func setUp() {
        super.setUp()
        Self.setAccessibilityAutomation(true)
    }

    override func tearDown() {
        Self.setAccessibilityAutomation(false)
        super.tearDown()
    }

    private static func setAccessibilityAutomation(_ isEnabled: Bool) {
        typealias Setter = @convention(c) (Int32) -> Void
        guard let library = dlopen("/usr/lib/libAccessibility.dylib", RTLD_NOW),
              let symbol = dlsym(library, "_AXSSetAutomationEnabled") else {
            return
        }
        unsafeBitCast(symbol, to: Setter.self)(isEnabled ? 1 : 0)
    }

    // MARK: - AidenRequestArrivalGuard

    func testArrivalGuardBlocksWithinWindowAndClearsAfterWindow() {
        let t0 = Date(timeIntervalSince1970: 1_800_000_000)
        var guardState = AidenRequestArrivalGuard.open
        XCTAssertFalse(guardState.blocks("req-1", now: t0))

        guardState = guardState.step(.arrived(requestID: "req-1", now: t0))
        XCTAssertTrue(guardState.blocks("req-1", now: t0))
        XCTAssertTrue(guardState.blocks("req-1", now: t0.addingTimeInterval(0.79)))
        XCTAssertFalse(guardState.blocks("req-1", now: t0.addingTimeInterval(0.8)))
        XCTAssertFalse(guardState.blocks("req-2", now: t0.addingTimeInterval(0.1)), "Guard scopes strictly to the arrived request")

        // Duplicate arrival for the same request keeps the original deadline.
        let same = guardState.step(.arrived(requestID: "req-1", now: t0.addingTimeInterval(0.5)))
        XCTAssertEqual(same, guardState)
    }

    func testArrivalGuardIsClockJumpSafe() {
        let t0 = Date(timeIntervalSince1970: 1_800_000_000)
        let guardState = AidenRequestArrivalGuard.open.step(.arrived(requestID: "req-1", now: t0))

        // Wall clock jumped backwards by 5 seconds: remaining time exceeds 2 * window -> fail open.
        XCTAssertFalse(guardState.blocks("req-1", now: t0.addingTimeInterval(-5)))
        // Wall clock jumped forward past the window -> fail open.
        XCTAssertFalse(guardState.blocks("req-1", now: t0.addingTimeInterval(10)))
    }

    func testArrivalGuardUnlocksImmediatelyOnDeliberateInspection() {
        let t0 = Date(timeIntervalSince1970: 1_800_000_000)
        var guardState = AidenRequestArrivalGuard.open.step(.arrived(requestID: "req-1", now: t0))
        XCTAssertTrue(guardState.blocks("req-1", now: t0.addingTimeInterval(0.1)))

        // Interacting with a different request leaves req-1 guarded.
        guardState = guardState.step(.interacted(requestID: "req-other"))
        XCTAssertTrue(guardState.blocks("req-1", now: t0.addingTimeInterval(0.1)))

        // Inspecting req-1 unlocks it immediately.
        guardState = guardState.step(.interacted(requestID: "req-1"))
        XCTAssertEqual(guardState, .open)
        XCTAssertFalse(guardState.blocks("req-1", now: t0.addingTimeInterval(0.1)))

        // Leaving resets any active guard.
        guardState = guardState.step(.arrived(requestID: "req-2", now: t0)).step(.left)
        XCTAssertEqual(guardState, .open)
    }

    func testRequestErrorLineStripsVerboseServerPrefix() {
        XCTAssertEqual(AidenRequestErrorLine.formatted("The server returned HTTP 500."), "HTTP 500")
        XCTAssertEqual(AidenRequestErrorLine.formatted("the server returned HTTP 504."), "HTTP 504")
        XCTAssertEqual(AidenRequestErrorLine.formatted("  The server returned 503 Service Unavailable.  "), "503 Service Unavailable")
        XCTAssertEqual(AidenRequestErrorLine.formatted("Offline."), "Offline")
        XCTAssertNil(AidenRequestErrorLine.formatted("   "))
    }

    func testTypedApprovalCardBlocksStrayTapUntilFlipAndKeepsFlipLiveWhilePending() throws {
        let card = try makeCommandApprovalCard(command: "swift test", explanation: "Runs the test suite.")
        let deny = card.denyButton

        var answers: [AidenApprovalCardButton] = []
        let window = try show(
            AidenTypedApprovalCard(
                card: card,
                canRespond: true,
                guardArrival: true,
                guardRequestID: "appr-1",
                inlineError: "The server returned HTTP 502.",
                onAnswer: { answers.append($0) }
            )
            .environment(\.aidenRequestArrivalGuardEnabled, true)
        )
        defer { close(window) }

        XCTAssertTrue(runMainLoop(until: { self.element("Deny", in: window) != nil }))
        XCTAssertTrue(accessibleElements(in: window).contains { $0.accessibilityLabel?.contains("HTTP 502") == true })

        // Immediate stray tap right after arrival is blocked by the 0.8s guard.
        _ = try XCTUnwrap(element("Deny", in: window)).accessibilityActivate()
        drainMainLoop(0.05)
        XCTAssertTrue(answers.isEmpty, "Stray tap during the 0.8s arrival guard should be ignored")

        // Flipping to the command deliberately unlocks the guard immediately.
        let flip = try XCTUnwrap(element("Show the command", in: window))
        XCTAssertTrue(flip.accessibilityActivate())
        XCTAssertTrue(runMainLoop(until: { self.element("Show what it will do", in: window) != nil }))

        // Now Deny goes through right away without waiting for 0.8s to elapse.
        _ = try XCTUnwrap(element("Deny", in: window)).accessibilityActivate()
        XCTAssertTrue(runMainLoop(until: { answers == [deny] }))
    }

    func testTypedApprovalCardKeepsCommandFlipEnabledWhileDecisionIsPending() throws {
        let card = try makeCommandApprovalCard(command: "swift build", explanation: "Builds the package.")
        let allow = try XCTUnwrap(card.allowButtons.first)

        let window = try show(
            AidenTypedApprovalCard(
                card: card,
                canRespond: true,
                answersEnabled: false,
                pendingDecision: allow,
                onAnswer: { _ in }
            )
        )
        defer { close(window) }

        let flip = try XCTUnwrap(waitForElement("Show the command", in: window))
        XCTAssertTrue(flip.accessibilityActivate())
        XCTAssertTrue(runMainLoop(until: { self.element("Show what it will do", in: window) != nil }))
    }

    // MARK: - AidenQuestionCard Collapse & Auto-Advance

    func testQuestionCollapseArithmeticAndCopy() {
        XCTAssertEqual(AidenQuestionCollapse.progress(start: 0, translation: 150, travel: 300), 0.5, accuracy: 0.001)
        XCTAssertEqual(AidenQuestionCollapse.progress(start: 0, translation: 999, travel: 300), 1.0, accuracy: 0.001)
        XCTAssertEqual(AidenQuestionCollapse.progress(start: 1, translation: -150, travel: 300), 0.5, accuracy: 0.001)
        XCTAssertEqual(AidenQuestionCollapse.progress(start: 0.4, translation: 50, travel: 0), 0.4, accuracy: 0.001)

        // Past threshold snaps to opposite state; short snaps back; flick overrides.
        XCTAssertTrue(AidenQuestionCollapse.settlesCollapsed(progress: 0.35, velocity: 0, startedCollapsed: false))
        XCTAssertFalse(AidenQuestionCollapse.settlesCollapsed(progress: 0.2, velocity: 0, startedCollapsed: false))
        XCTAssertTrue(AidenQuestionCollapse.settlesCollapsed(progress: 0.1, velocity: 850, startedCollapsed: false))
        XCTAssertFalse(AidenQuestionCollapse.settlesCollapsed(progress: 0.9, velocity: -850, startedCollapsed: true))
        XCTAssertFalse(AidenQuestionCollapse.settlesCollapsed(progress: 0.65, velocity: 0, startedCollapsed: true))
        XCTAssertTrue(AidenQuestionCollapse.settlesCollapsed(progress: 0.8, velocity: 0, startedCollapsed: true))

        // Copy for 1-question and multi-question prompts.
        let single = [AidenRemoteQuestion(
            question: "Proceed?", header: "Confirm", multiSelect: false,
            options: [AidenRemoteQuestionOption(label: "Yes", description: "")]
        )]
        XCTAssertEqual(
            AidenQuestionCollapse.collapsedSummary(questions: single, draft: AidenQuestionComposerDraft(questions: single)),
            "1 question waiting"
        )

        let multi = [
            AidenRemoteQuestion(question: "Q1?", header: "One", multiSelect: false, options: [AidenRemoteQuestionOption(label: "A", description: "")]),
            AidenRemoteQuestion(question: "Q2?", header: "Two", multiSelect: false, options: [AidenRemoteQuestionOption(label: "B", description: "")]),
            AidenRemoteQuestion(question: "Q3?", header: "Three", multiSelect: false, options: [AidenRemoteQuestionOption(label: "C", description: "")]),
        ]
        var draft = AidenQuestionComposerDraft(questions: multi)
        XCTAssertEqual(AidenQuestionCollapse.collapsedSummary(questions: multi, draft: draft), "3 questions left")
        draft.toggle("A", questions: multi)
        XCTAssertEqual(AidenQuestionCollapse.collapsedSummary(questions: multi, draft: draft), "2 questions left")
        draft.move(to: 1, questions: multi)
        draft.toggle("B", questions: multi)
        XCTAssertEqual(AidenQuestionCollapse.collapsedSummary(questions: multi, draft: draft), "1 question waiting")
        draft.move(to: 2, questions: multi)
        draft.toggle("C", questions: multi)
        XCTAssertEqual(AidenQuestionCollapse.collapsedSummary(questions: multi, draft: draft), "Ready to send")
    }

    func testQuestionAutoAdvanceDelaysAndNextUnansweredSelection() {
        XCTAssertEqual(AidenQuestionAutoAdvance.delay(reduceMotion: false), .milliseconds(280))
        XCTAssertEqual(AidenQuestionAutoAdvance.delay(reduceMotion: true), .milliseconds(120))

        let questions = [
            AidenRemoteQuestion(question: "Q1?", header: "One", multiSelect: false, options: [AidenRemoteQuestionOption(label: "A", description: "")]),
            AidenRemoteQuestion(question: "Q2?", header: "Two", multiSelect: false, options: [AidenRemoteQuestionOption(label: "B (Recommended)", description: "")]),
            AidenRemoteQuestion(question: "Q3?", header: "Three", multiSelect: false, options: [AidenRemoteQuestionOption(label: "C", description: "")]),
            AidenRemoteQuestion(question: "Q4?", header: "Four", multiSelect: true, options: [AidenRemoteQuestionOption(label: "D", description: "")]),
        ]
        var draft = AidenQuestionComposerDraft(questions: questions)
        // Before picking Q1, cannot advance.
        XCTAssertNil(AidenQuestionAutoAdvance.nextUnansweredIndex(after: 0, questions: questions, draft: draft))

        // Picking Q1 skips Q2 (already has recommended selection) and lands on Q3.
        draft.toggle("A", questions: questions)
        XCTAssertEqual(AidenQuestionAutoAdvance.nextUnansweredIndex(after: 0, questions: questions, draft: draft), 2)

        // Opening custom answer cancels auto-advance.
        draft.customOpen.insert(0)
        XCTAssertNil(AidenQuestionAutoAdvance.nextUnansweredIndex(after: 0, questions: questions, draft: draft))

        // Multi-select never auto-advances.
        draft.move(to: 3, questions: questions)
        draft.toggle("D", questions: questions)
        XCTAssertNil(AidenQuestionAutoAdvance.nextUnansweredIndex(after: 3, questions: questions, draft: draft))
    }

    func testQuestionCardSingleSelectAutoAdvancesAndPreservesSelectionAcrossCollapse() throws {
        let prompt = AidenPendingQuestion(
            id: "multi-q",
            questions: [
                AidenRemoteQuestion(
                    question: "Pick framework",
                    header: "Framework",
                    multiSelect: false,
                    options: [AidenRemoteQuestionOption(label: "SwiftUI", description: "Native")]
                ),
                AidenRemoteQuestion(
                    question: "Pick target",
                    header: "Target",
                    multiSelect: false,
                    options: [AidenRemoteQuestionOption(label: "iOS", description: "Phone")]
                ),
            ],
            expiresAt: .distantFuture,
            canRespond: true
        )

        var stops = 0
        var submitted: AidenQuestionRespondRequest?
        let window = try show(
            VStack(spacing: 0) {
                AidenQuestionCard(
                    prompt: prompt,
                    stop: AidenDockStop(label: "Stop", isEnabled: true) { stops += 1 },
                    onSubmit: { submitted = $0 }
                )
                Spacer(minLength: 0)
            }
            .environment(\.aidenReduceMotion, true)
        )
        defer { close(window) }

        let option = try XCTUnwrap(waitForElement("SwiftUI", in: window))
        XCTAssertTrue(option.accessibilityActivate())
        // Reduce Motion auto-advance moves to question 2 after 120ms.
        XCTAssertTrue(
            runMainLoop(until: { self.element("Pick target", in: window) != nil }, timeout: 3),
            "Single-select option did not auto-advance to the next unanswered question"
        )

        // Collapse via VoiceOver action (unwrapped — must be exposed, never silently skipped),
        // verify Stop remains reachable in the collapsed bar, then expand and submit.
        let question2 = try XCTUnwrap(element("Pick target", in: window))
        let collapseAction = try XCTUnwrap(
            question2.accessibilityCustomActions?.first { $0.name == "Collapse" }
                ?? accessibleElements(in: window).compactMap(\.accessibilityCustomActions).flatMap { $0 }.first { $0.name == "Collapse" },
            "VoiceOver Collapse custom action must be exposed on the open question card"
        )
        XCTAssertTrue(collapseAction.actionHandler?(collapseAction) ?? false)
        XCTAssertTrue(runMainLoop(until: {
            self.accessibleElements(in: window).contains {
                ($0 as? UIAccessibilityIdentification)?.accessibilityIdentifier == "aiden.question-card.expand"
                    || ($0.accessibilityLabel?.contains("1 question waiting") == true)
            }
        }, timeout: 3))
        XCTAssertNotNil(element("Stop", in: window), "Stop must stay reachable in the collapsed bar")
        _ = try XCTUnwrap(element("Stop", in: window)).accessibilityActivate()
        XCTAssertTrue(runMainLoop(until: { stops == 1 }))

        let expand = try XCTUnwrap(accessibleElements(in: window).first {
            ($0 as? UIAccessibilityIdentification)?.accessibilityIdentifier == "aiden.question-card.expand"
                || ($0.accessibilityLabel?.contains("1 question waiting") == true)
        })
        XCTAssertTrue(expand.accessibilityActivate())
        XCTAssertTrue(runMainLoop(until: { self.element("Pick target", in: window) != nil }, timeout: 3))

        // Submit from question 2 still carries the preserved Q1 selection.
        let send = try XCTUnwrap(waitForElement("Send answer", in: window))
        XCTAssertTrue(send.accessibilityActivate())
        XCTAssertTrue(runMainLoop(until: { submitted != nil }))
        XCTAssertEqual(submitted?.cancelled, false)
        XCTAssertEqual(submitted?.answers, [.option(questionIndex: 0, answer: "SwiftUI")])
    }

    func testQuestionCollapseSettleDisablesGeometryAnimationUnderReduceMotionAndYieldsWhenScrolled() {
        // Reduce Motion must return nil so layout height snaps instead of sliding.
        XCTAssertNil(AidenQuestionCollapse.settleAnimation(
            from: 0.2, to: 1, velocity: 400, travel: 260, reduceMotion: true
        ))
        XCTAssertNotNil(AidenQuestionCollapse.settleAnimation(
            from: 0.2, to: 1, velocity: 400, travel: 260, reduceMotion: false
        ))

        // Nested UIScrollView scrolled mid-options must prevent downward collapse claiming.
        let scroll = UIScrollView(frame: CGRect(x: 0, y: 0, width: 320, height: 200))
        scroll.contentSize = CGSize(width: 320, height: 600)
        scroll.contentOffset = .zero
        XCTAssertTrue(AidenQuestionCollapsePanRecognizer.scrollViewIsAtTop(scroll))
        XCTAssertTrue(AidenQuestionCollapsePanRecognizer.shouldClaim(
            dx: 2, dy: 20, isCollapsed: false, isMidway: false, listAtTop: true
        ))

        scroll.contentOffset = CGPoint(x: 0, y: 40)
        XCTAssertFalse(AidenQuestionCollapsePanRecognizer.scrollViewIsAtTop(scroll))
        XCTAssertFalse(AidenQuestionCollapsePanRecognizer.shouldClaim(
            dx: 2, dy: 20, isCollapsed: false, isMidway: false, listAtTop: false
        ))
        // Collapsed bar claims upward drag only; horizontal drags fail.
        XCTAssertTrue(AidenQuestionCollapsePanRecognizer.shouldClaim(
            dx: 1, dy: -16, isCollapsed: true, isMidway: false, listAtTop: false
        ))
        XCTAssertFalse(AidenQuestionCollapsePanRecognizer.shouldClaim(
            dx: 20, dy: 4, isCollapsed: false, isMidway: false, listAtTop: true
        ))
    }

    func testQuestionCardCancelsAutoAdvanceWhenCustomInputOpens() throws {
        let prompt = AidenPendingQuestion(
            id: "cancel-auto-advance",
            questions: [
                AidenRemoteQuestion(
                    question: "Pick one",
                    header: "One",
                    multiSelect: false,
                    options: [AidenRemoteQuestionOption(label: "Alpha", description: "")]
                ),
                AidenRemoteQuestion(
                    question: "Second question",
                    header: "Two",
                    multiSelect: false,
                    options: [AidenRemoteQuestionOption(label: "Beta", description: "")]
                ),
            ],
            expiresAt: .distantFuture,
            canRespond: true
        )
        let window = try show(
            VStack(spacing: 0) {
                AidenQuestionCard(prompt: prompt, onSubmit: { _ in })
                Spacer(minLength: 0)
            }
        )
        defer { close(window) }

        let alpha = try XCTUnwrap(waitForElement("Alpha", in: window))
        XCTAssertTrue(alpha.accessibilityActivate())
        // Immediately tap "Type your own answer" before the 280ms auto-advance fires.
        let custom = try XCTUnwrap(waitForElement("Type your own answer", in: window))
        XCTAssertTrue(custom.accessibilityActivate())
        drainMainLoop(0.4)
        XCTAssertNotNil(element("Pick one", in: window), "Auto-advance must cancel once custom input opens")
        XCTAssertNil(element("Second question", in: window))
    }

    func testLiveApprovalFeedbackPreservesInlineErrorAcrossTransientNilAndGuardsOnlyLiveArrivals() throws {
        let card = try makeCommandApprovalCard(command: "swift test", explanation: "Runs tests.")
        let deny = card.denyButton
        var state = AidenLiveApprovalFeedbackState()

        // Snapshot populates an already-present approval before streaming starts -> never guarded.
        state.onAppear(currentApprovalID: nil, isStreaming: false)
        state.approvalIDChanged(to: "pre-existing", isStreaming: false)
        XCTAssertFalse(state.shouldGuardArrival(for: "pre-existing"))

        // A new approval arriving during a live stream -> guarded.
        state.approvalIDChanged(to: "live-1", isStreaming: true)
        XCTAssertTrue(state.shouldGuardArrival(for: "live-1"))
        XCTAssertNil(state.inlineError(for: "live-1", presentedError: "Stale unrelated error"))

        // Attempting Deny records attemptedApprovalID; transient pendingApproval = nil during
        // respondToApproval must NOT clear attemptedApprovalID so restoring live-1 surfaces inlineError.
        state.recordTypedAttempt(approvalID: "live-1", button: deny)
        state.approvalIDChanged(to: nil, isStreaming: true)
        state.respondingChanged(isResponding: false)
        state.approvalIDChanged(to: "live-1", isStreaming: true)
        XCTAssertEqual(state.inlineError(for: "live-1", presentedError: "HTTP 502"), "HTTP 502")

        // A subsequent different approval clears the previous attempt's error scope.
        state.approvalIDChanged(to: "live-2", isStreaming: true)
        XCTAssertNil(state.inlineError(for: "live-2", presentedError: "HTTP 502"))
        XCTAssertTrue(state.shouldGuardArrival(for: "live-2"))
    }

    func testLongQuestionAtAX5KeepsSkipAndSendInsideCap() throws {
        let options = (1...6).map { index in
            AidenRemoteQuestionOption(
                label: "Option \(index)",
                description: "Detailed explanation for choice \(index) that wraps across multiple lines at AX5."
            )
        }
        let prompt = AidenPendingQuestion(
            id: "ax5-question",
            questions: [AidenRemoteQuestion(
                question: "Which rollout strategy should Aiden apply for this workspace?",
                header: "Rollout",
                multiSelect: false,
                options: options
            )],
            expiresAt: .distantFuture,
            canRespond: true
        )
        let window = try show(
            VStack(spacing: 0) {
                AidenQuestionCard(prompt: prompt, onSubmit: { _ in })
                Spacer(minLength: 0)
            }
            .dynamicTypeSize(.accessibility5)
        )
        defer { close(window) }

        XCTAssertTrue(runMainLoop(until: {
            self.element("Skip", in: window) != nil && self.element("Send answer", in: window) != nil
        }))
        let cardTop = try XCTUnwrap(element("Which rollout strategy should Aiden apply for this workspace?", in: window))
            .accessibilityFrame.minY - AidenSpacing.m
        for label in ["Skip", "Send answer"] {
            let frame = try XCTUnwrap(element(label, in: window)).accessibilityFrame
            XCTAssertLessThanOrEqual(frame.maxY, cardTop + 540 + 1, "\(label) clipped past AX5 card cap")
        }
    }

    // MARK: - AidenActivityMark Visibility Gate

    func testActivityMarkGatesOnTabPresenceScenePhaseAndScrollVisibility() {
        XCTAssertTrue(AidenActivityMark.shouldAnimate(
            active: true, systemReduceMotion: false, appReduceMotion: false, lowPowerMode: false,
            tabIsShowing: true, scenePhase: .active, isOnScreen: true
        ))
        XCTAssertFalse(AidenActivityMark.shouldAnimate(
            active: false, systemReduceMotion: false, appReduceMotion: false, lowPowerMode: false,
            tabIsShowing: true, scenePhase: .active, isOnScreen: true
        ))
        XCTAssertFalse(AidenActivityMark.shouldAnimate(
            active: true, systemReduceMotion: false, appReduceMotion: false, lowPowerMode: false,
            tabIsShowing: false, scenePhase: .active, isOnScreen: true
        ))
        XCTAssertFalse(AidenActivityMark.shouldAnimate(
            active: true, systemReduceMotion: false, appReduceMotion: false, lowPowerMode: false,
            tabIsShowing: true, scenePhase: .background, isOnScreen: true
        ))
        XCTAssertFalse(AidenActivityMark.shouldAnimate(
            active: true, systemReduceMotion: false, appReduceMotion: false, lowPowerMode: false,
            tabIsShowing: true, scenePhase: .active, isOnScreen: false
        ))
        XCTAssertFalse(AidenActivityMark.shouldAnimate(
            active: true, systemReduceMotion: false, appReduceMotion: true, lowPowerMode: false,
            tabIsShowing: true, scenePhase: .active, isOnScreen: true
        ))
    }

    // MARK: - AidenSubagentTree

    func testSubagentTreeOrdersDepthFirstCapsDepthAt4AndGuardsCycles() throws {
        let root = try makeAgent(id: "root", parentId: nil, label: "Root")
        let childA = try makeAgent(id: "child-a", parentId: "root", label: "Child A")
        let childB = try makeAgent(id: "child-b", parentId: "root", label: "Child B")
        let depth2 = try makeAgent(id: "d2", parentId: "child-a", label: "Depth 2")
        let depth3 = try makeAgent(id: "d3", parentId: "d2", label: "Depth 3")
        let depth4 = try makeAgent(id: "d4", parentId: "d3", label: "Depth 4")
        let depth5 = try makeAgent(id: "d5", parentId: "d4", label: "Depth 5")

        // Input order intentionally scrambles children before root to confirm DFS placement.
        let rows = AidenSubagentTree.rows(from: [depth5, childA, root, depth3, childB, depth2, depth4])
        XCTAssertEqual(rows.map(\.id), ["root", "child-a", "d2", "d3", "d4", "d5", "child-b"])
        XCTAssertEqual(rows.map(\.depth), [0, 1, 2, 3, 4, 5, 1])
        XCTAssertEqual(rows.map(\.visualDepth), [0, 1, 2, 3, 4, 4, 1], "Visual indentation must cap at depth 4")
        XCTAssertEqual(rows[1].accessibilityParentContext, "Subagent of Root")
        XCTAssertTrue(rows[0].hasVisibleChildren)
        XCTAssertTrue(rows[1].hasFollowingSibling, "Child B follows Child A at depth 1")
        XCTAssertFalse(rows[6].hasFollowingSibling)
        XCTAssertEqual(rows[2].ancestorContinues, [true], "Root's trunk continues down to Child B")

        // Cycle guard keeps every node visible without hanging.
        let cycA = try makeAgent(id: "cyc-a", parentId: "cyc-b", label: "Cycle A")
        let cycB = try makeAgent(id: "cyc-b", parentId: "cyc-a", label: "Cycle B")
        let cycleRows = AidenSubagentTree.rows(from: [cycA, cycB])
        XCTAssertEqual(Set(cycleRows.map(\.id)), ["cyc-a", "cyc-b"])
        XCTAssertEqual(cycleRows.count, 2)

        // Orphan parent (missing from roster) attaches as a clean top-level root.
        let orphan = try makeAgent(id: "orphan", parentId: "missing-parent", label: "Orphan")
        let orphanRows = AidenSubagentTree.rows(from: [orphan])
        XCTAssertEqual(orphanRows.map(\.depth), [0])
        XCTAssertNil(orphanRows.first?.parentLabel)
        XCTAssertFalse(orphanRows.first?.drawsGuides ?? true)
    }

    func testSubagentTreeLinksThroughUnlistedIntermediateParent() throws {
        let root = try makeAgent(id: "root", parentId: nil, label: "Root", state: "running")
        let finishedMiddle = try makeAgent(id: "mid", parentId: "root", label: "Mid", state: "completed")
        let activeLeaf = try makeAgent(id: "leaf", parentId: "mid", label: "Leaf", state: "running")

        let rows = AidenSubagentTree.rows(from: [root, activeLeaf], allAgents: [root, finishedMiddle, activeLeaf])
        XCTAssertEqual(rows.map(\.id), ["root", "leaf"])
        XCTAssertEqual(rows[1].depth, 1)
        XCTAssertEqual(rows[1].parentLabel, "Root")
        XCTAssertEqual(rows[1].accessibilityParentContext, "Subagent of Root")
    }

    // MARK: - AidenLiveWorkingAnchorPresentation

    func testLiveWorkingAnchorShowsImmediateStoppingWithStillMarkAndPausedShimmer() {
        let stopping = AidenLiveWorkingAnchorPresentation.resolve(
            isStopping: true,
            isWaitingForNetwork: false,
            streamState: .running,
            runningToolName: "run_command",
            hasLiveText: true
        )
        XCTAssertEqual(stopping.label, "Stopping…")
        XCTAssertFalse(stopping.isMarkActive)
        XCTAssertTrue(stopping.pausesShimmer)

        let offline = AidenLiveWorkingAnchorPresentation.resolve(
            isStopping: false,
            isWaitingForNetwork: true,
            streamState: .running,
            runningToolName: "read_file",
            hasLiveText: false
        )
        XCTAssertEqual(offline.label, "Waiting for network")
        XCTAssertFalse(offline.isMarkActive)
        XCTAssertTrue(offline.pausesShimmer)

        let searching = AidenLiveWorkingAnchorPresentation.resolve(
            isStopping: false,
            isWaitingForNetwork: false,
            streamState: .running,
            runningToolName: "grep",
            hasLiveText: false
        )
        XCTAssertEqual(searching.label, "Searching…")
        XCTAssertEqual(searching.mark, .scanGrid)
        XCTAssertTrue(searching.isMarkActive)
        XCTAssertFalse(searching.pausesShimmer)
    }

    // MARK: - Helpers

    private func makeCommandApprovalCard(command: String, explanation: String) throws -> AidenApprovalCardModel {
        let object: [String: Any] = [
            "kind": "mac",
            "mac": "shell",
            "title": "Run on your Mac?",
            "arguments": [],
            "body": ["text": command, "format": "command"],
            "explanation": explanation,
            "buttons": [
                ["label": "Deny", "decision": "deny", "answered": "Denied"],
                ["label": "Allow once", "decision": "allow", "answered": "Allowed once"],
            ],
        ]
        let data = try JSONSerialization.data(withJSONObject: object)
        return try AidenRemoteJSONDecoder.decode(AidenApprovalCardModel.self, from: data)
    }

    private func makeAgent(
        id: String,
        parentId: String?,
        label: String,
        state: String = "running"
    ) throws -> AidenRemoteChatAgent {
        var object: [String: Any] = [
            "agentId": id,
            "depth": parentId == nil ? 1 : 2,
            "revision": 1,
            "role": "scout",
            "label": label,
            "taskPreview": "Inspect \(label)",
            "state": state,
            "startedAt": "2026-11-28T12:00:00.000Z",
            "updatedAt": "2026-11-28T12:00:05.000Z",
            "modelId": "claude-sonnet",
            "turns": 1,
            "tools": 2,
            "tokens": 500,
        ]
        if let parentId { object["parentAgentId"] = parentId }
        if state == "completed" { object["finishedAt"] = "2026-11-28T12:00:05.000Z" }
        let data = try JSONSerialization.data(withJSONObject: object)
        return try AidenRemoteJSONDecoder.decode(AidenRemoteChatAgent.self, from: data)
    }

    private func show(_ view: some View, width: CGFloat = 390) throws -> UIWindow {
        func connectedScene() -> UIWindowScene? {
            UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first
        }
        _ = runMainLoop(until: { connectedScene() != nil }, timeout: 10)
        let scene = try XCTUnwrap(connectedScene())
        let window = UIWindow(windowScene: scene)
        window.frame = CGRect(x: 0, y: 0, width: width, height: 800)
        window.rootViewController = UIHostingController(rootView: view.environment(AidenHapticCenter()))
        window.makeKeyAndVisible()
        drainMainLoop(0.15)
        return window
    }

    private func close(_ window: UIWindow) {
        window.isHidden = true
        window.rootViewController = nil
    }

    private func waitForElement(_ label: String, in window: UIWindow, timeout: TimeInterval = 5) -> NSObject? {
        var found: NSObject?
        _ = runMainLoop(until: {
            found = self.element(label, in: window)
            return found != nil
        }, timeout: timeout)
        return found
    }

    private func element(_ label: String, in window: UIWindow) -> NSObject? {
        accessibleElements(in: window).first { $0.accessibilityLabel == label }
    }

    private func accessibleElements(in root: NSObject) -> [NSObject] {
        var found: [NSObject] = []
        func walk(_ object: NSObject) {
            if object.isAccessibilityElement {
                found.append(object)
                return
            }
            if let elements = object.accessibilityElements {
                elements.compactMap { $0 as? NSObject }.forEach(walk)
            }
            (object as? UIView)?.subviews.forEach(walk)
        }
        walk(root)
        return found
    }

    private func runMainLoop(until condition: () -> Bool, timeout: TimeInterval = 3) -> Bool {
        let deadline = Date().addingTimeInterval(timeout)
        while !condition(), Date() < deadline {
            RunLoop.main.run(until: Date().addingTimeInterval(0.01))
        }
        return condition()
    }

    private func drainMainLoop(_ seconds: TimeInterval = 0.2) {
        RunLoop.main.run(until: Date().addingTimeInterval(seconds))
    }
}
