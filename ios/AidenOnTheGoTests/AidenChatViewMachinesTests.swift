import XCTest
@testable import AidenOnTheGo

final class AidenChatViewMachinesTests: XCTestCase {
    // MARK: - chat-screen-lifetime

    func testChatScreenLifetimeRebuildsAndRecovers() {
        var machine = AidenChatScreenLifetimeMachine()
        XCTAssertEqual(machine.state, .unseen)
        XCTAssertFalse(machine.isShowing)
        XCTAssertFalse(machine.isRebuilding)

        XCTAssertEqual(machine.handle(.appeared), [])
        XCTAssertEqual(machine.state, .showing(count: 1))
        XCTAssertTrue(machine.isShowing)

        XCTAssertEqual(machine.handle(.rebuilding), [])
        XCTAssertEqual(machine.state, .rebuilding(count: 1))
        XCTAssertTrue(machine.isShowing)
        XCTAssertTrue(machine.isRebuilding)

        let effects = machine.handle(.disappeared(isKept: false))
        XCTAssertEqual(effects, [.startBackstop(1)])
        XCTAssertEqual(machine.state, .awaitingRebuiltView(token: 1))
        XCTAssertFalse(machine.isShowing)
        XCTAssertTrue(machine.isRebuilding)

        XCTAssertEqual(machine.handle(.appeared), [.cancelBackstop])
        XCTAssertEqual(machine.state, .showing(count: 1))
        XCTAssertFalse(machine.isRebuilding)

        // Late backstop from the cancelled swap is silently ignored.
        _ = AidenMachineTrace.take(from: AidenChatScreenLifetimeMachine.self)
        XCTAssertEqual(machine.handle(.backstopFired(token: 1, isKept: false)), [])
        XCTAssertEqual(machine.state, .showing(count: 1))
        XCTAssertTrue(AidenMachineTrace.take(from: AidenChatScreenLifetimeMachine.self).isEmpty)
    }

    func testChatScreenLifetimeBackstopHidesOrLeavesAndRefusesIllegalDisappears() {
        var machine = AidenChatScreenLifetimeMachine()
        _ = AidenMachineTrace.take(from: AidenChatScreenLifetimeMachine.self)

        // Disappearing while unseen is refused.
        XCTAssertEqual(machine.handle(.disappeared(isKept: true)), [])
        XCTAssertEqual(AidenMachineTrace.take(from: AidenChatScreenLifetimeMachine.self).count, 1)

        // Rebuilding while unseen is a harmless no-op.
        XCTAssertEqual(machine.handle(.rebuilding), [])
        XCTAssertEqual(machine.state, .unseen)

        // Multiple views showing: leaving one keeps it showing.
        _ = machine.handle(.appeared)
        _ = machine.handle(.appeared)
        XCTAssertEqual(machine.handle(.disappeared(isKept: false)), [])
        XCTAssertEqual(machine.state, .showing(count: 1))

        // Backstop expires when kept -> hidden, then paths drop it -> left.
        _ = machine.handle(.rebuilding)
        XCTAssertEqual(machine.handle(.disappeared(isKept: true)), [.startBackstop(1)])
        // Stale token ignored.
        XCTAssertEqual(machine.handle(.backstopFired(token: 99, isKept: false)), [])
        XCTAssertEqual(machine.state, .awaitingRebuiltView(token: 1))
        // Current token hides.
        XCTAssertEqual(machine.handle(.backstopFired(token: 1, isKept: true)), [.runHeldHide])
        XCTAssertEqual(machine.state, .hidden)

        // Disappearing again while hidden is refused.
        XCTAssertEqual(machine.handle(.disappeared(isKept: false)), [])
        XCTAssertEqual(AidenMachineTrace.take(from: AidenChatScreenLifetimeMachine.self).count, 1)

        // Paths check while still kept stays hidden; once dropped leaves.
        XCTAssertEqual(machine.handle(.pathsChecked(isKept: true)), [])
        XCTAssertEqual(machine.state, .hidden)
        XCTAssertEqual(machine.handle(.pathsChecked(isKept: false)), [.runLeft])
        XCTAssertEqual(machine.state, .left)
        // Second paths check once left does not runLeft twice.
        XCTAssertEqual(machine.handle(.pathsChecked(isKept: false)), [])
    }

    func testChatScreenLifetimeBackstopLeavesImmediatelyWhenUnkept() {
        var machine = AidenChatScreenLifetimeMachine()
        _ = machine.handle(.appeared)
        _ = machine.handle(.rebuilding)
        XCTAssertEqual(machine.handle(.disappeared(isKept: false)), [.startBackstop(1)])
        XCTAssertEqual(machine.handle(.backstopFired(token: 1, isKept: false)), [.runHeldHide, .runLeft])
        XCTAssertEqual(machine.state, .left)
    }

    // MARK: - chat-detail-presentations

    func testWorkspaceFilePresentationClearsReferenceOnDismissAndRefusesDoubleDismiss() {
        var machine = AidenWorkspaceFilePresentationMachine()
        _ = AidenMachineTrace.take(from: AidenWorkspaceFilePresentationMachine.self)

        XCTAssertFalse(machine.isPresented)
        XCTAssertNil(machine.reference)

        machine.handle(.dismiss)
        XCTAssertEqual(AidenMachineTrace.take(from: AidenWorkspaceFilePresentationMachine.self).count, 1)

        machine.handle(.open(reference: "./README.md"))
        XCTAssertTrue(machine.isPresented)
        XCTAssertEqual(machine.reference, "./README.md")

        machine.handle(.dismiss)
        XCTAssertFalse(machine.isPresented)
        XCTAssertNil(machine.reference)
    }

    func testRenamePromptTrimsTitleAndRefusesClosedEdits() {
        var machine = AidenRenamePromptMachine()
        _ = AidenMachineTrace.take(from: AidenRenamePromptMachine.self)

        machine.handle(.edit("Ghost"))
        XCTAssertEqual(AidenMachineTrace.take(from: AidenRenamePromptMachine.self).count, 1)
        XCTAssertFalse(machine.isPresented)

        machine.handle(.begin(title: "Old"))
        XCTAssertTrue(machine.isPresented)
        XCTAssertEqual(machine.trimmedTitle, "Old")

        machine.handle(.edit("   "))
        XCTAssertNil(machine.trimmedTitle)

        machine.handle(.edit("  New name  "))
        XCTAssertEqual(machine.trimmedTitle, "New name")

        machine.handle(.dismiss)
        XCTAssertFalse(machine.isPresented)
        XCTAssertEqual(machine.title, "")
    }

    // MARK: - chat-browser-recording-card

    func testBrowserRecordingCardClearsFailureOnDisposeAndRemovesStaleFiles() {
        var machine = AidenBrowserRecordingCardMachine()
        _ = AidenMachineTrace.take(from: AidenBrowserRecordingCardMachine.self)

        let firstURL = URL(fileURLWithPath: "/tmp/rec-1.mp4")
        let staleURL = URL(fileURLWithPath: "/tmp/rec-stale.mp4")

        XCTAssertEqual(machine.handle(.play), [.load(1)])
        XCTAssertTrue(machine.isLoading)

        // Second play while loading is refused.
        XCTAssertEqual(machine.handle(.play), [])
        XCTAssertEqual(AidenMachineTrace.take(from: AidenBrowserRecordingCardMachine.self).count, 1)

        // Stale load result deletes its file without changing state.
        XCTAssertEqual(machine.handle(.finished(99, .ready(staleURL))), [.removeFile(staleURL)])
        XCTAssertEqual(machine.state, .loading(1))

        // Failure transitions to failed, then dispose + activate clears the old failure.
        XCTAssertEqual(machine.handle(.finished(1, .missing)), [])
        XCTAssertEqual(machine.failure, .missing)
        XCTAssertEqual(machine.handle(.dispose), [])
        XCTAssertNil(machine.failure)
        XCTAssertEqual(machine.handle(.activate), [])
        XCTAssertEqual(machine.state, .idle)
        XCTAssertNil(machine.failure)

        // Ready plays and release removes the owned file.
        XCTAssertEqual(machine.handle(.play), [.load(3)])
        XCTAssertEqual(machine.handle(.finished(3, .ready(firstURL))), [])
        XCTAssertEqual(machine.playingURL, firstURL)
        XCTAssertEqual(machine.handle(.release(firstURL)), [.removeFile(firstURL)])
        XCTAssertEqual(machine.state, .idle)
    }

    // MARK: - chat-visual-viewer-presentation

    func testVisualViewerHandsOffToGalleryOnDismissAndRefusesIllegalEvents() {
        var machine = AidenVisualViewerPresentationMachine()
        _ = AidenMachineTrace.take(from: AidenVisualViewerPresentationMachine.self)

        // Illegal events while closed.
        machine.handle(.viewerDismissed)
        machine.handle(.galleryDismissed)
        machine.handle(.requestGalleryFromViewer("att-1"))
        XCTAssertEqual(AidenMachineTrace.take(from: AidenVisualViewerPresentationMachine.self).count, 3)

        // Viewer -> request gallery -> beginViewerDismiss -> viewerDismissed -> gallery -> galleryDismissed -> closed.
        machine.handle(.openViewer)
        XCTAssertTrue(machine.isViewerPresented)
        XCTAssertNil(machine.galleryAttachmentID)

        machine.handle(.requestGalleryFromViewer("att-1"))
        XCTAssertTrue(machine.isViewerPresented)
        XCTAssertNil(machine.galleryAttachmentID)

        machine.handle(.beginViewerDismiss)
        XCTAssertFalse(machine.isViewerPresented)
        XCTAssertNil(machine.galleryAttachmentID, "Gallery waits for viewer onDismiss")

        machine.handle(.viewerDismissed)
        XCTAssertFalse(machine.isViewerPresented)
        XCTAssertEqual(machine.galleryAttachmentID, "att-1")

        machine.handle(.galleryDismissed)
        XCTAssertEqual(machine.state, .closed)
    }
}
