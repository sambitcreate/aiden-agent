import Darwin
import SwiftUI
import UIKit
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

    // MARK: - chat-app-control-panel

    func testAppControlPanelFencesLoadApplyAndClearsOnUnavailable() {
        var machine = AidenAppControlPanelMachine()
        _ = AidenMachineTrace.take(from: AidenAppControlPanelMachine.self)

        let snapshot = AidenAppControlSnapshot(
            version: 1,
            title: "Aiden settings",
            target: "mac",
            policy: "safe",
            rows: []
        )
        let operation = AidenAppControlOperation(
            control: "approval_mode",
            value: .text("ask"),
            expectedRevision: "rev-1",
            operationId: "op-1"
        )
        let unknownReceipt = AidenAppControlReceipt(
            status: "outcome_unknown",
            operationId: "op-1",
            control: "approval_mode",
            value: .text("ask"),
            scope: "Paired computer",
            effective: "now",
            warning: nil
        )
        let appliedReceipt = AidenAppControlReceipt(
            status: "applied",
            operationId: "op-1",
            control: "approval_mode",
            value: .text("ask"),
            scope: "Paired computer",
            effective: "now",
            warning: nil
        )

        // Illegal while unavailable.
        XCTAssertEqual(machine.handle(.proposed(operation)), [])
        XCTAssertEqual(machine.handle(.applyConfirmed), [])
        XCTAssertEqual(machine.handle(.checkChangeRequested), [])
        XCTAssertEqual(AidenMachineTrace.take(from: AidenAppControlPanelMachine.self).count, 3)

        // Available -> load token 1 -> stale load token ignored -> real load -> propose -> confirm -> apply.
        XCTAssertEqual(machine.handle(.availabilityChanged(true)), [.load(1)])
        XCTAssertEqual(machine.handle(.loaded(token: 99, snapshot)), [])
        XCTAssertNil(machine.snapshot)
        XCTAssertEqual(machine.handle(.loaded(token: 1, snapshot)), [])
        XCTAssertEqual(machine.snapshot, snapshot)

        XCTAssertEqual(machine.handle(.proposed(operation)), [])
        XCTAssertEqual(machine.confirmation, operation)
        XCTAssertEqual(machine.handle(.applyConfirmed), [.apply(operation, 2)])
        XCTAssertTrue(machine.isPending)

        // outcome_unknown retains retryOperation across reload AND across cancelling another proposal.
        XCTAssertEqual(machine.handle(.applied(token: 99, unknownReceipt)), [])
        XCTAssertEqual(machine.handle(.applied(token: 2, unknownReceipt)), [.load(3)])
        XCTAssertFalse(machine.canInteract)
        XCTAssertEqual(machine.handle(.loaded(token: 3, snapshot)), [])
        XCTAssertTrue(machine.canInteract)
        XCTAssertEqual(machine.retryOperation, operation)

        let secondOperation = AidenAppControlOperation(control: "other", value: .boolean(false), expectedRevision: "2", operationId: "op-2")
        XCTAssertEqual(machine.handle(.proposed(secondOperation)), [])
        XCTAssertEqual(machine.confirmation, secondOperation)
        XCTAssertEqual(machine.retryOperation, operation)
        XCTAssertEqual(machine.handle(.confirmationDismissed), [])
        XCTAssertNil(machine.confirmation)
        XCTAssertEqual(machine.retryOperation, operation, "Cancelling a proposal must preserve unresolved retryOperation")

        XCTAssertEqual(machine.handle(.checkChangeRequested), [.apply(operation, 4)])
        // Cancellation recovers from .applying to .unconfirmed instead of wedging.
        XCTAssertEqual(machine.handle(.applyCancelled(token: 4)), [])
        XCTAssertFalse(machine.isPending)
        XCTAssertEqual(machine.retryOperation, operation)

        XCTAssertEqual(machine.handle(.checkChangeRequested), [.apply(operation, 5)])
        XCTAssertEqual(machine.handle(.applied(token: 5, appliedReceipt)), [.load(6)])
        // Load cancellation with lastSnapshot recovers cleanly to .ready.
        XCTAssertEqual(machine.handle(.loadCancelled(token: 6)), [])
        XCTAssertTrue(machine.canInteract)
        XCTAssertNil(machine.retryOperation)
        XCTAssertEqual(machine.status, "Saved.")

        // Becoming unavailable drops snapshot and clears cache.
        XCTAssertEqual(machine.handle(.availabilityChanged(false)), [.clearCache])
        XCTAssertNil(machine.snapshot)
        XCTAssertFalse(machine.canInteract)
    }

    // MARK: - chat-app-proposal-card

    func testAppProposalCardHoldsSecretsOnlyWhilePendingAndFencesTokens() {
        var machine = AidenAppProposalCardMachine()
        _ = AidenMachineTrace.take(from: AidenAppProposalCardMachine.self)

        let digest = String(repeating: "a", count: 64)
        let pendingView = AidenAppProposalView(
            version: 1,
            id: "prop-1",
            chatId: "chat-1",
            workspaceId: nil,
            kind: "mcp.save",
            status: "pending",
            title: "Add server",
            summary: "Adds MCP server",
            details: [],
            warnings: nil,
            digest: digest,
            scopeOptions: [
                AidenAppProposalScopeOption(id: "global", label: "Global", description: nil, digest: digest),
            ],
            defaultScopeId: "global",
            secretFields: [
                AidenAppProposalSecretField(key: "api_key", label: "API key", description: nil, required: true, placeholder: nil),
            ],
            oauthServerId: nil,
            approveLabel: "Approve",
            createdAt: 1,
            settledAt: nil,
            outcomeMessage: nil,
            remoteSupported: true
        )
        let approvedView = AidenAppProposalView(
            version: 1,
            id: "prop-1",
            chatId: "chat-1",
            workspaceId: nil,
            kind: "mcp.save",
            status: "approved",
            title: "Add server",
            summary: "Adds MCP server",
            details: [],
            warnings: nil,
            digest: digest,
            scopeOptions: nil,
            defaultScopeId: nil,
            secretFields: nil,
            oauthServerId: nil,
            approveLabel: nil,
            createdAt: 1,
            settledAt: 2,
            outcomeMessage: "Applied.",
            remoteSupported: true
        )

        // Illegal while unavailable.
        XCTAssertEqual(machine.handle(.secretChanged(key: "api_key", value: "sk-1")), [])
        XCTAssertEqual(machine.handle(.submitRequested(decision: "approve", canRespond: true)), [])
        XCTAssertEqual(AidenMachineTrace.take(from: AidenAppProposalCardMachine.self).count, 2)

        XCTAssertEqual(machine.handle(.availabilityChanged(true, cachedView: pendingView)), [.load(1)])
        XCTAssertFalse(machine.canInteract, "Inputs must stay disabled while loading over a cached view")
        XCTAssertEqual(machine.view, pendingView)
        // Load cancellation adopts the cached view instead of wedging in .loading.
        XCTAssertEqual(machine.handle(.loadCancelled(token: 1)), [])
        XCTAssertTrue(machine.canInteract)

        XCTAssertEqual(machine.handle(.availabilityChanged(true)), [.load(2)])
        XCTAssertEqual(machine.handle(.loaded(token: 99, pendingView)), [])
        XCTAssertEqual(machine.handle(.loaded(token: 2, pendingView)), [])
        XCTAssertTrue(machine.canInteract)

        _ = machine.handle(.secretChanged(key: "api_key", value: "sk-secret"))
        XCTAssertEqual(machine.secretValues["api_key"], "sk-secret")

        let effects = machine.handle(.submitRequested(decision: "approve", canRespond: true))
        XCTAssertEqual(
            effects,
            [.submit(AidenAppProposalDecision(decision: "approve", digest: digest, scopeId: "global", secrets: ["api_key": "sk-secret"]), 3)]
        )
        XCTAssertTrue(machine.isBusy)
        XCTAssertFalse(machine.canInteract)
        XCTAssertTrue(machine.secretValues.isEmpty, "Secrets must drop immediately upon leaving .pending")

        // Submit cancellation unwedges back to .pending without retaining secrets.
        XCTAssertEqual(machine.handle(.submitCancelled(token: 3)), [])
        XCTAssertFalse(machine.isBusy)
        XCTAssertTrue(machine.canInteract)
        XCTAssertTrue(machine.secretValues.isEmpty)

        // Settling externalViewChanged unwedges an in-flight submit.
        XCTAssertEqual(machine.handle(.submitRequested(decision: "approve", canRespond: true)).count, 1)
        XCTAssertTrue(machine.isBusy)
        XCTAssertEqual(machine.handle(.externalViewChanged(approvedView)), [])
        XCTAssertFalse(machine.isBusy)
        XCTAssertEqual(machine.view?.status, "approved")
        // Late submit completion for the old token is ignored.
        XCTAssertEqual(machine.handle(.submitted(token: 4, pendingView)), [])
        XCTAssertEqual(machine.view?.status, "approved")

        XCTAssertEqual(machine.handle(.disappeared), [.clearCache])
        XCTAssertEqual(machine.state, .unavailable)
    }

    // MARK: - bots-chat-start-and-feed & bots-chat-route

    func testBotSessionFeedLifecycleFencesEndedTokensAndReopensOnGrantChanges() {
        var machine = AidenBotSessionFeedLifecycleMachine()
        _ = AidenMachineTrace.take(from: AidenBotSessionFeedLifecycleMachine.self)

        XCTAssertEqual(machine.handle(.startFailed(key: "m1|0")), [])
        XCTAssertEqual(AidenMachineTrace.take(from: AidenBotSessionFeedLifecycleMachine.self).count, 1)

        XCTAssertEqual(machine.handle(.beginStart(key: "m1|0")), [])
        XCTAssertEqual(machine.handle(.startFailed(key: "m1|0")), [])
        XCTAssertTrue(machine.isFailed)

        XCTAssertEqual(machine.handle(.startFeed(key: "m1|1", grants: [.botAllowed])), [.openFeed(token: 1)])
        XCTAssertTrue(machine.isRunning(for: "m1|1"))
        XCTAssertEqual(machine.handle(.beginStart(key: "m1|1")), [], "Same key adopts running feed")

        // Grant change reopens feed once; identical grants are a no-op.
        XCTAssertEqual(machine.handle(.grantsChanged([.botAllowed])), [])
        XCTAssertEqual(machine.handle(.grantsChanged([.botAllowed, .botPlans])), [.reopenFeed([.botAllowed, .botPlans])])

        // Starting a new feed cancels the previous one and fences old ended tokens.
        XCTAssertEqual(machine.handle(.startFeed(key: "m2|0", grants: [])), [.cancelFeed, .openFeed(token: 2)])
        XCTAssertEqual(machine.handle(.feedEnded(token: 1)), [], "Stale feed completion must not clear newer feed")
        XCTAssertTrue(machine.isRunning(for: "m2|0"))

        XCTAssertEqual(machine.handle(.feedEnded(token: 2)), [.clearModel])
        XCTAssertFalse(machine.isRunning(for: "m2|0"))
    }

    func testBotChatSheetMachineHandsOffSessionActionOnDismissAndEnforcesExclusivity() {
        var machine = AidenBotChatSheetMachine<String>()
        _ = AidenMachineTrace.take(from: AidenBotChatSheetMachine<String>.self)

        XCTAssertEqual(machine.handle(.openSession), [])
        XCTAssertTrue(machine.isShowingSession)
        // Cannot open another modal while session sheet is up.
        XCTAssertEqual(machine.handle(.openFiles("grant-1")), [])
        XCTAssertEqual(machine.handle(.openPeerExchange("ex-1")), [])
        XCTAssertEqual(AidenMachineTrace.take(from: AidenBotChatSheetMachine<String>.self).count, 2)

        // Choose action -> waits for dismiss -> emits action -> opens files cleanly.
        XCTAssertEqual(machine.handle(.chooseSessionAction(.files)), [])
        XCTAssertFalse(machine.isShowingSession)
        XCTAssertTrue(machine.hasActiveModal)
        XCTAssertEqual(machine.handle(.sessionDismissed), [.runSessionAction(.files)])
        XCTAssertFalse(machine.hasActiveModal)

        XCTAssertEqual(machine.handle(.openFiles("grant-1")), [])
        XCTAssertEqual(machine.filesGrant, "grant-1")
        XCTAssertEqual(machine.handle(.dismissModal), [])
        XCTAssertNil(machine.filesGrant)
    }

    // MARK: - remote-background-jobs, remote-spending-notice & models-agent-roster-navigation

    func testBackgroundJobsMachineFencesStaleChatsAndEmitsStopHaptics() {
        var machine = AidenBackgroundJobsMachine()
        _ = AidenMachineTrace.take(from: AidenBackgroundJobsMachine.self)

        // Illegal stop before a chat is loaded.
        XCTAssertEqual(machine.handle(.stopRequested(jobId: "j1", hasTransport: true)), [])
        XCTAssertEqual(AidenMachineTrace.take(from: AidenBackgroundJobsMachine.self).count, 1)

        let start = Date(timeIntervalSince1970: 1_800_000_000)
        let running = AidenBackgroundJob(
            id: "j1", label: "Dev server", state: .running,
            startedAt: start, endedAt: nil, exitCode: nil, endReason: nil, fromCommand: false, ports: [5173]
        )
        let stopped = AidenBackgroundJob(
            id: "j1", label: "Dev server", state: .stopped,
            startedAt: start, endedAt: start.addingTimeInterval(10), exitCode: nil, endReason: "person", fromCommand: false, ports: []
        )

        XCTAssertEqual(machine.handle(.refreshRequested(chatId: "chat-1", hasTransport: true)), [.load(chatId: "chat-1", token: 1)])
        // Stale chat or token ignored.
        XCTAssertEqual(machine.handle(.refreshSucceeded(chatId: "chat-2", token: 1, jobs: [running])), [])
        XCTAssertEqual(machine.handle(.refreshSucceeded(chatId: "chat-1", token: 99, jobs: [running])), [])
        XCTAssertTrue(machine.state.jobs.isEmpty)

        XCTAssertEqual(machine.handle(.refreshSucceeded(chatId: "chat-1", token: 1, jobs: [running])), [])
        XCTAssertEqual(machine.state.jobs, [running])

        // Stop emits actionStopped on confirmation and error on failure.
        XCTAssertEqual(machine.handle(.stopRequested(jobId: "j1", hasTransport: true)), [.stop(chatId: "chat-1", jobId: "j1", token: 2)])
        XCTAssertEqual(
            machine.handle(.stopSucceeded(chatId: "chat-1", jobId: "j1", token: 2, jobs: [stopped])),
            [.playHaptic(.actionStopped)]
        )
        XCTAssertEqual(machine.state.jobs, [stopped])

        XCTAssertEqual(machine.handle(.stopRequested(jobId: "j1", hasTransport: true)), [.stop(chatId: "chat-1", jobId: "j1", token: 3)])
        XCTAssertEqual(
            machine.handle(.stopFailed(chatId: "chat-1", jobId: "j1", token: 3, message: "Offline")),
            [.playHaptic(.error)]
        )
        XCTAssertEqual(machine.state.errorMessage, "Offline")
    }

    func testSpendingNoticeMachineFencesOwnersAndRefreshesOnConflict() {
        var machine = AidenSpendingNoticeMachine()
        _ = AidenMachineTrace.take(from: AidenSpendingNoticeMachine.self)

        // Illegal allowMore without loaded spending.
        XCTAssertEqual(machine.handle(.allowMoreRequested(hasTransport: true)), [])
        XCTAssertEqual(AidenMachineTrace.take(from: AidenSpendingNoticeMachine.self).count, 1)

        let owner = AidenSpendingOwner.chat("chat-1")
        let reached = AidenSpending(
            period: .chat,
            state: .reached,
            limitUsd: 5.0,
            allowedUsd: 5.0,
            spentUsd: 5.0,
            allowMoreUsd: 5.0,
            periodStart: nil,
            periodEnd: nil,
            revision: "rev-1"
        )
        XCTAssertEqual(machine.handle(.refreshRequested(owner: owner, hasTransport: true)), [.load(owner: owner, token: 1)])
        XCTAssertEqual(machine.handle(.refreshSucceeded(owner: owner, token: 1, spending: reached)), [])
        XCTAssertEqual(machine.state.spending, reached)

        XCTAssertEqual(machine.handle(.allowMoreRequested(hasTransport: true)), [.allowMore(owner: owner, revision: "rev-1", token: 2)])
        XCTAssertTrue(machine.state.isAllowing)
        // 409 conflict triggers a fresh reload instead of keeping allowing stuck.
        XCTAssertEqual(machine.handle(.allowMoreConflict(owner: owner, token: 2)), [.load(owner: owner, token: 3)])
        XCTAssertFalse(machine.state.isAllowing)
    }

    func testAgentRosterNavigationDismissesOnConnectionOrReadabilityLoss() {
        var machine = AidenAgentRosterNavigationMachine()
        XCTAssertEqual(machine.handle(.pathChanged(["a1", "a2"])), [])
        XCTAssertEqual(machine.path, ["a1", "a2"])

        XCTAssertEqual(machine.handle(.selectTurn("turn-2")), [.loadTurn("turn-2")])
        XCTAssertEqual(machine.selectedTurnID, "turn-2")
        XCTAssertTrue(machine.path.isEmpty)
        // Re-selecting the same turn on the roster is a no-op.
        XCTAssertEqual(machine.handle(.selectTurn("turn-2")), [])

        XCTAssertEqual(machine.handle(.pathChanged(["b1"])), [])
        XCTAssertEqual(machine.handle(.chatChanged), [])
        XCTAssertTrue(machine.path.isEmpty)

        XCTAssertEqual(machine.handle(.pathChanged(["c1"])), [])
        XCTAssertEqual(machine.handle(.readabilityChanged(false)), [.dismissSheet])
        XCTAssertTrue(machine.path.isEmpty)
        XCTAssertEqual(machine.state, .unavailable)

        XCTAssertEqual(machine.handle(.readabilityChanged(true)), [])
        XCTAssertEqual(machine.handle(.pathChanged(["d1"])), [])
        XCTAssertEqual(machine.handle(.connectionChanged), [.dismissSheet])
        XCTAssertTrue(machine.path.isEmpty)
        XCTAssertEqual(machine.state, .unavailable)
    }

    // MARK: - chat-attachment-picker-overlay, library & thumbnail

    func testAttachmentOverlayFencesMountAndCloseTokens() {
        var machine = AidenAttachmentOverlayMachine()
        XCTAssertEqual(machine.handle(.modeChanged(.menu, reduceMotion: false)), [.scheduleMountReveal(token: 1, mode: .menu)])
        XCTAssertFalse(machine.isVisuallyPresented)
        XCTAssertEqual(machine.renderedMode, .menu)

        // Stale mount token ignored; matching token reveals.
        XCTAssertEqual(machine.handle(.mountFrameArrived(token: 99)), [])
        XCTAssertFalse(machine.isVisuallyPresented)
        XCTAssertEqual(machine.handle(.mountFrameArrived(token: 1)), [])
        XCTAssertTrue(machine.isVisuallyPresented)

        // Closing schedules finish; reopening before close finishes fences the stale close token.
        XCTAssertEqual(machine.handle(.modeChanged(.closed, reduceMotion: false)), [.scheduleCloseFinish(token: 2, mode: .menu)])
        XCTAssertFalse(machine.isVisuallyPresented)
        XCTAssertEqual(machine.handle(.modeChanged(.photos, reduceMotion: false)), [.scheduleMountReveal(token: 3, mode: .photos)])
        XCTAssertEqual(machine.handle(.closeFinished(token: 2)), [])
        XCTAssertEqual(machine.renderedMode, .photos)
        XCTAssertEqual(machine.handle(.mountFrameArrived(token: 3)), [])
        XCTAssertTrue(machine.isVisuallyPresented)

        // Reduce motion hides non-quickPhotos immediately without close delay.
        XCTAssertEqual(machine.handle(.modeChanged(.closed, reduceMotion: true)), [])
        XCTAssertEqual(machine.state, .hidden)
    }

    func testAttachmentLibraryFencesStaleLoadsAndEmitsSelectionEffect() {
        var machine = AidenAttachmentPickerLibraryMachine()
        _ = AidenMachineTrace.take(from: AidenAttachmentPickerLibraryMachine.self)

        // Toggling while closed is refused.
        XCTAssertEqual(machine.handle(.toggleAsset(id: "a1", capacity: 3)), [])
        XCTAssertEqual(AidenMachineTrace.take(from: AidenAttachmentPickerLibraryMachine.self).count, 1)

        _ = machine.handle(.beginShowingPhotos)
        let gen1 = machine.libraryGeneration
        _ = machine.handle(.backToMenu)
        // Stale load from gen1 after returning to menu is ignored.
        _ = machine.handle(.libraryLoaded(generation: gen1, assetIDs: ["a1"], authorized: true, limited: false))
        XCTAssertEqual(machine.mode, .menu)

        _ = machine.handle(.beginShowingPhotos)
        let gen2 = machine.libraryGeneration
        _ = machine.handle(.libraryLoaded(generation: gen2, assetIDs: ["a1", "a2"], authorized: true, limited: true))
        XCTAssertEqual(machine.libraryStatus, .ready(limited: true))

        XCTAssertEqual(machine.handle(.toggleAsset(id: "a1", capacity: 1)), [.selectionChanged])
        XCTAssertEqual(machine.selectedAssetIDs, ["a1"])
        // Over capacity does not emit selectionChanged.
        XCTAssertEqual(machine.handle(.toggleAsset(id: "a2", capacity: 1)), [])
        XCTAssertEqual(machine.selectedAssetIDs, ["a1"])
    }

    func testPhotoThumbnailMachineFencesStaleCompletionsOnReuse() {
        var machine = AidenPhotoThumbnailMachine()
        XCTAssertEqual(machine.handle(.appear(assetID: "p1")), [.startRequest(assetID: "p1", token: 1)])
        // Reuse swaps asset -> cancels previous, clears image, starts token 2.
        XCTAssertEqual(
            machine.handle(.assetChanged(assetID: "p2")),
            [.cancelRequest, .clearImage, .startRequest(assetID: "p2", token: 2)]
        )
        // Stale completion for token 1 ignored.
        XCTAssertEqual(machine.handle(.completed(token: 1, succeeded: true)), [])
        XCTAssertEqual(machine.state, .requesting(assetID: "p2", token: 2))

        XCTAssertEqual(machine.handle(.completed(token: 2, succeeded: true)), [])
        XCTAssertEqual(machine.state, .loaded(assetID: "p2"))
        XCTAssertEqual(machine.handle(.disappear), [])
        XCTAssertEqual(machine.state, .idle)
    }

    @MainActor
    func testAttachmentMenuLayoutExpandsForQuickPhotosWithoutOpeningPhotoLibrary() {
        let picker = AidenAttachmentPickerState()
        picker.openMenu()
        XCTAssertEqual(picker.mode, .menu)
        XCTAssertEqual(picker.libraryStatus, .idle, "Opening Add must never trigger PHAsset library loading")

        let withoutQuick = AidenAttachmentPickerLayout.resolve(
            containerSize: CGSize(width: 393, height: 852),
            mode: .menu,
            attachmentButtonCenter: CGPoint(x: 42, y: 786),
            widthIsRegular: false,
            includesQuickPhotos: false
        )
        let withQuick = AidenAttachmentPickerLayout.resolve(
            containerSize: CGSize(width: 393, height: 852),
            mode: .menu,
            attachmentButtonCenter: CGPoint(x: 42, y: 786),
            widthIsRegular: false,
            includesQuickPhotos: true
        )
        XCTAssertGreaterThan(withQuick.panelSize.height, withoutQuick.panelSize.height)
    }

    @MainActor
    func testForkSheetOffersSummaryOnlyWhenSupported() throws {
        typealias Setter = @convention(c) (Int32) -> Void
        let lib = dlopen("/usr/lib/libAccessibility.dylib", RTLD_NOW)
        let setter = lib.flatMap { dlsym($0, "_AXSSetAutomationEnabled") }.map { unsafeBitCast($0, to: Setter.self) }
        setter?(1)
        defer { setter?(0) }

        func accessibleLabels(in root: NSObject) -> Set<String> {
            var found: Set<String> = []
            func walk(_ object: NSObject) {
                if object.isAccessibilityElement {
                    if let label = object.accessibilityLabel, !label.isEmpty { found.insert(label) }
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

        func renderedLabels(for rootView: some View) throws -> Set<String> {
            let scene = try XCTUnwrap(
                UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first
            )
            let window = UIWindow(windowScene: scene)
            window.frame = CGRect(x: 0, y: 0, width: 393, height: 852)
            window.rootViewController = UIHostingController(rootView: rootView)
            window.makeKeyAndVisible()
            defer {
                window.isHidden = true
                window.rootViewController = nil
            }
            let deadline = Date().addingTimeInterval(3)
            var labels = accessibleLabels(in: window)
            while !labels.contains("Fork from here"), Date() < deadline {
                RunLoop.main.run(until: Date().addingTimeInterval(0.02))
                labels = accessibleLabels(in: window)
            }
            return labels
        }

        let withSummaryLabels = try renderedLabels(for: AidenForkSummarySheet(
            supportsSummary: true,
            onForkHere: {},
            onFork: { _ in }
        ))
        XCTAssertTrue(withSummaryLabels.contains("Fork from here"))
        XCTAssertTrue(withSummaryLabels.contains("Fork with summary"))
        XCTAssertTrue(withSummaryLabels.contains("Focus the summary on (optional)"))

        let withoutSummaryLabels = try renderedLabels(for: AidenForkSummarySheet(
            supportsSummary: false,
            onForkHere: {},
            onFork: { _ in }
        ))
        XCTAssertTrue(withoutSummaryLabels.contains("Fork from here"))
        XCTAssertFalse(withoutSummaryLabels.contains("Fork with summary"))
        XCTAssertFalse(withoutSummaryLabels.contains("Focus the summary on (optional)"))
        XCTAssertEqual(AidenForkSummarySheet.bounded(String(repeating: "a", count: 1_200)).utf16.count, AidenChatForkSummary.maximumFocusLength)
    }
}
