import Photos
import SwiftUI
import UIKit
import UIKit.UIGestureRecognizerSubclass
import UniformTypeIdentifiers

enum AidenChatAttachmentCoordinateSpace {
    static let name = "aiden-chat-attachment-coordinate-space"
}

struct AidenAttachmentButtonCenterPreferenceKey: PreferenceKey {
    static let defaultValue: CGPoint? = nil

    static func reduce(value: inout CGPoint?, nextValue: () -> CGPoint?) {
        value = nextValue() ?? value
    }
}

/// True while a chat's composer holds attachments, for whatever would close it.
struct AidenChatHoldsAttachmentsKey: PreferenceKey {
    static let defaultValue = false

    static func reduce(value: inout Bool, nextValue: () -> Bool) {
        value = value || nextValue()
    }
}

/// The reader's place in a transcript, kept across a rebuild of its views:
/// the row they're reading and how far into it, and where the rows built
/// now are, so a rebuilt screen can scroll back there.
@MainActor
class AidenTranscriptPlace {
    /// Where the reader is while scrolled away from the latest; nil while
    /// following the latest.
    var readingPlace: AidenReadingPlace?
    /// Where the rows built now are in the transcript's content
    /// (`AidenTranscriptRowSpace`), and how tall the part the transcript
    /// shows clear of the bars and the composer is: the reading place when a
    /// scroll settles. A layout change alone never moves the reading place.
    private(set) var rowFrames: [String: CGRect] = [:]
    var visibleHeight: CGFloat = 0
    /// Which screen's rows each frame came from (`setRowFrame`).
    private var rowFrameScreens: [String: UUID] = [:]
    /// The screen that appeared most recently, and the ones it replaced.
    private var shownScreen: UUID?
    private var replacedScreens: Set<UUID> = []

    /// A row's frame as the screen `screen` built it, or nil as that row
    /// leaves. A fold builds the new screen's rows before the old screen's
    /// leave, so a leaving row only takes back a frame its own screen gave:
    /// the frames are in the content's space and don't move with scrolling,
    /// so a row the new screen already measured wouldn't report again.
    /// Returns true when the row the reading place is in took a new height:
    /// the anchor that brought the reader back was worked out from the old
    /// one, so it has to be worked out again.
    @discardableResult
    func setRowFrame(_ frame: CGRect?, for id: String, from screen: UUID) -> Bool {
        // A screen a newer one replaced is on its way out: whatever its rows
        // report, late, is at the width it had.
        guard !replacedScreens.contains(screen) else { return false }
        let heldRowHeight = readingPlace?.rowID == id ? rowFrames[id]?.height : nil
        if let frame {
            rowFrames[id] = frame
            rowFrameScreens[id] = screen
        } else if rowFrameScreens[id] == screen {
            rowFrames[id] = nil
            rowFrameScreens[id] = nil
        }
        guard readingPlace?.rowID == id, let height = rowFrames[id]?.height else { return false }
        return heldRowHeight.map { abs($0 - height) > 0.5 } ?? true
    }

    /// `screen` appeared, so only its rows' frames count from now on. Its rows
    /// may have reported before it appeared, so those stay; frames from the
    /// screen it replaces go.
    func screenAppeared(_ screen: UUID) {
        guard screen != shownScreen else { return }
        if let shownScreen { replacedScreens.insert(shownScreen) }
        shownScreen = screen
        replacedScreens.remove(screen)
        for (id, owner) in rowFrameScreens where replacedScreens.contains(owner) {
            rowFrames[id] = nil
            rowFrameScreens[id] = nil
        }
    }
}

/// What a chat screen keeps across a rebuild of its views: the transcript and
/// its model, the composer with its draft, attachments and voice, the
/// attachment picker, and the reader's place.
@MainActor
final class AidenChatScreenParts: AidenTranscriptPlace {
    let model: AidenChatViewModel
    let composerSession: AidenComposerSession
    let follow: AidenTranscriptFollowController
    let attachmentPicker: AidenAttachmentPickerState
    let botToolsModel: AidenBotChatToolsModel?
    /// Which visual rows draw live and how each one stands, kept with the
    /// screen so an iPhone Duo fold doesn't send every row back to its snapshot.
    let liveVisualSlots: AidenLiveVisualSlots

    init(
        model: AidenChatViewModel,
        composerSession: AidenComposerSession? = nil,
        botToolsModel: AidenBotChatToolsModel?
    ) {
        self.model = model
        self.composerSession = composerSession ?? AidenComposerSession(draftOwner: model, attachmentOwner: model)
        follow = AidenTranscriptFollowController()
        attachmentPicker = AidenAttachmentPickerState()
        self.botToolsModel = botToolsModel
        liveVisualSlots = AidenLiveVisualSlots(
            hostKey: { [weak model] in model?.liveVisualHostKey ?? "" },
            hostMemory: .shared
        )
        super.init()
    }
}

/// One chat's screen state, held by the shell rather than by its views
/// (`AidenChatScreens`). Opening or closing an iPhone Duo swaps the shell's
/// containers, which builds the screen's views again: SwiftUI reports the old
/// ones gone and new ones there. The new views take the same parts, so the
/// reader stays in the same chat at the same place with the same draft,
/// attachments and voice. For the moment of the swap both views can hold the
/// same parts, the composer's session included; only the one on screen takes
/// input.
///
/// Nothing here waits to find out what happened. The shell says when it's
/// about to swap (`rebuilding()`), so a view that leaves then is coming back
/// and the screen stays live. Any other leave hides it at once: it stops
/// listening and saves the draft. Once its chat is also on no tab, which the
/// paths say, it lets its attachments go and the shell forgets it.
@MainActor
final class AidenChatScreen {
    private(set) var parts: AidenChatScreenParts?
    private var lifetime = AidenChatScreenLifetimeMachine()
    /// What a hidden screen lets go of once its chat has left every tab,
    /// from the view that hid it.
    private var letGo: (@MainActor () -> Void)?
    /// What a view that left during a swap would have done had it not been
    /// a swap, for the backstop.
    private var heldHide: (@MainActor () -> Void)?
    private var backstopSlot = AidenTaskSlot<AidenChatScreenLifetimeMachine.Token>()
    /// Home's Send, for the chat's model once a view makes it.
    private var launchSend: AidenLaunchSend?
    /// One-shot ask to focus the chat's composer once its initial draft loads
    /// (for example, "Ask Aiden" from Scheduled Tasks).
    private(set) var wantsComposerFocus = false
    private let isOpen: @MainActor () -> Bool
    private let onLeft: @MainActor () -> Void
    private let pause: @MainActor (Duration) async -> Void

    /// How long a swap may take before a view that left during it counts as
    /// gone. Only a backstop: the next view's appearance is what normally
    /// ends a swap.
    static let rebuildBackstop = Duration.seconds(2)

    init(
        isOpen: @escaping @MainActor () -> Bool,
        onLeft: @escaping @MainActor () -> Void = {},
        pause: @escaping @MainActor (Duration) async -> Void = { try? await Task.sleep(for: $0) }
    ) {
        self.isOpen = isOpen
        self.onLeft = onLeft
        self.pause = pause
    }

    var isShowing: Bool { lifetime.isShowing }
    var isRebuilding: Bool { lifetime.isRebuilding }

    /// The parts the first view made, or `make`'s.
    func parts(_ make: () -> AidenChatScreenParts) -> AidenChatScreenParts {
        if let parts { return parts }
        let made = make()
        parts = made
        return made
    }

    /// Holds Home's words for this chat to send as soon as it opens.
    func queueLaunchSend(_ launch: AidenLaunchSend) {
        if let parts { parts.model.queueLaunchSend(launch) } else { launchSend = launch }
    }

    /// Home's Send is still waiting for a view to make the chat's model.
    /// The shell keeps such a screen even with its chat on no tab, so
    /// opening the chat later still sends the words.
    var hasLaunchSend: Bool { launchSend != nil }

    /// The held send, once.
    func takeLaunchSend() -> AidenLaunchSend? {
        defer { launchSend = nil }
        return launchSend
    }

    /// Asks the chat's composer to raise the keyboard once the screen has
    /// loaded its prefilled draft.
    func queueComposerFocus() {
        wantsComposerFocus = true
    }

    /// Consumes the one-shot composer focus request.
    func takeComposerFocus() -> Bool {
        guard wantsComposerFocus else { return false }
        wantsComposerFocus = false
        return true
    }

    /// The shell is about to swap its containers. A screen on screen now gets
    /// a new view, so the old one leaving isn't the reader leaving.
    func rebuilding() {
        _ = apply(.rebuilding)
    }

    func appeared() {
        _ = apply(.appeared)
    }

    /// A view of this screen left. With no view left it's hidden at once,
    /// unless the shell is swapping its containers, and let go if its chat
    /// is on no tab. Returns the backstop while a swap holds the hide, for
    /// tests.
    @discardableResult
    func disappeared(
        hidden: @escaping @MainActor () -> Void,
        left: @escaping @MainActor () -> Void
    ) -> Task<Void, Never>? {
        letGo = left
        return apply(.disappeared(isKept: isKept), hidden: hidden)
    }

    /// The paths changed. A hidden screen whose chat is on no tab lets go
    /// and the shell forgets it.
    func leaveIfClosed() {
        _ = apply(.pathsChecked(isKept: isKept))
    }

    private var isKept: Bool { isOpen() || hasLaunchSend }

    @discardableResult
    private func apply(
        _ event: AidenChatScreenLifetimeMachine.Event,
        hidden: (@MainActor () -> Void)? = nil
    ) -> Task<Void, Never>? {
        var startedBackstop: Task<Void, Never>?
        for effect in lifetime.handle(event) {
            switch effect {
            case .cancelBackstop:
                heldHide = nil
                backstopSlot.cancel()
            case .startBackstop(let token):
                heldHide = hidden
                startedBackstop = backstopSlot.start(token) { [weak self, pause] in
                    await pause(Self.rebuildBackstop)
                    guard !Task.isCancelled, let self else { return }
                    _ = self.backstopSlot.finish(token)
                    _ = self.apply(.backstopFired(token: token, isKept: self.isKept))
                }
            case .runHidden:
                hidden?()
            case .runHeldHide:
                heldHide?()
                heldHide = nil
            case .runLeft:
                letGo?()
                letGo = nil
                onLeft()
            }
        }
        return startedBackstop
    }
}

struct AidenChatDetailView: View {
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.aidenPalette) private var palette
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.scenePhase) private var scenePhase
    @State private var model: AidenChatViewModel
    /// What a Bot chat's header avatar shows, spoken by the title capsule.
    @State private var settledBotAvatar: AidenBotAvatarState = .idle
    /// Lives here, not in the composer, so a question card taking the composer's
    /// place leaves dictation and attachment preparation running.
    @State private var composerSession: AidenComposerSession
    @State private var sceneRefreshGate = AidenSceneRefreshGate(refreshOnFirstActivation: false)
    @State private var chatLoadEpoch = 0
    /// The message to scroll back to once a page of earlier messages is laid out.
    @State private var keptPlaceID: String?
    /// This screen's rows, as against those of the screen a fold replaces.
    @State private var rowFrameScreen = UUID()
    @State private var botToolsModel: AidenBotChatToolsModel?
    @State private var botSheet: AidenBotChatSheet?
    @State private var isConfirmingBotDelete = false
    @Environment(\.dismiss) private var dismissChat
    @Environment(\.aidenConversationMachine) private var conversationMachine
    @State private var workspaceFilePresentation = AidenWorkspaceFilePresentationMachine()
    /// The latest run's Git review, opened over the chat.
    @State private var showsRunGit = false
    @State private var progressSheet: AidenProgressSheet?
    @State private var follow: AidenTranscriptFollowController
    /// The one settled message whose footer a tap has shown.
    @State private var footerReveal = AidenMessageFooterReveal()
    @State private var attachmentPicker: AidenAttachmentPickerState
    /// Everything above that outlives these views, and the reader's place.
    @State private var parts: AidenChatScreenParts
    @State private var pendingAttachmentPreview: AidenAttachmentGallerySelection?
    @State private var reconnectGrace = AidenReconnectGracePolicy()
    @State private var reconnectGraceEpoch = 0
    @State private var showsPairing = false
    @State private var showsModelPickerFromRecovery = false
    /// Prevents immediate non-animated `followLatest` callbacks (message count
    /// or composer inset collapse in the same send turn) from cancelling an
    /// active `scheduleSendScroll` glide.
    @State private var sendScrollToken: UInt64 = 0
    @State private var isSendScrollInFlight = false
    @State private var coordinator: AidenRemoteCoordinator?
    @State private var forkSummaryRequest: AidenForkSummaryRequest?
    @State private var simulators = AidenChatSimulatorsModel()
    @State private var simulatorViewer: AidenSimulatorViewerModel?
    @State private var simulatorRefreshEpoch = 0
    @State private var spending = AidenSpendingNoticeModel()
    @State private var backgroundJobs = AidenBackgroundJobsModel()
    @State private var showsBackgroundJobs = false
    @State private var isChoosingContinueWorkspace = false
    @State private var sessionSheetHandoff = AidenSheetHandoff<Bool, AidenSessionAction>()
    @State private var renamePrompt = AidenRenamePromptMachine()
    let autoStartVoice: Bool
    let autoStartCamera: Bool
    let allowsMutations: Bool
    /// Opens a chat this one was forked into. Nil hides the fork actions,
    /// for surfaces that cannot navigate to a new Workspace chat.
    private let onOpenChat: (@MainActor (AidenChat) -> Void)?
    /// The machine this chat stays on when the default moves.
    private let pinnedOwner: String?
    /// The shell's hold on this chat's screen, when it keeps one.
    private let screen: AidenChatScreen?

    init(
        coordinator: AidenRemoteCoordinator,
        chat: AidenChat,
        owner: AidenRemoteRequestContext,
        autoStartVoice: Bool = false,
        autoStartCamera: Bool = false,
        allowsMutations: Bool = true,
        onChatUpdated: @escaping @MainActor (AidenChat) -> Void = { _ in },
        onChatActivityChanged: @escaping @MainActor (String, AidenChatSummaryActivity) -> Void = { _, _ in },
        onOpenChat: (@MainActor (AidenChat) -> Void)? = nil,
        composerSession: AidenComposerSession? = nil,
        screen: AidenChatScreen? = nil
    ) {
        _coordinator = State(initialValue: coordinator)
        self.onOpenChat = onOpenChat
        pinnedOwner = owner.instanceId
        self.screen = screen
        let make = {
            AidenChatScreenParts(
                model: AidenChatViewModel(
                    coordinator: coordinator,
                    chat: chat,
                    owner: owner,
                    allowsMutations: allowsMutations,
                    onChatUpdated: onChatUpdated,
                    onChatActivityChanged: onChatActivityChanged
                ),
                composerSession: composerSession,
                botToolsModel: chat.botId.map {
                    AidenBotChatToolsModel(chatID: chat.id, botID: $0, machine: owner.instanceId)
                }
            )
        }
        let parts = screen?.parts(make) ?? make()
        if let launch = screen?.takeLaunchSend() { parts.model.queueLaunchSend(launch) }
        _parts = State(initialValue: parts)
        _model = State(initialValue: parts.model)
        _composerSession = State(initialValue: parts.composerSession)
        _follow = State(initialValue: parts.follow)
        _attachmentPicker = State(initialValue: parts.attachmentPicker)
        _botToolsModel = State(initialValue: parts.botToolsModel)
        self.autoStartVoice = autoStartVoice
        self.autoStartCamera = autoStartCamera
        self.allowsMutations = allowsMutations
    }

#if DEBUG
    init(readOnlyFixture chat: AidenChat) {
        _coordinator = State(initialValue: nil)
        let parts = AidenChatScreenParts(model: AidenChatViewModel(readOnlyFixture: chat), botToolsModel: nil)
        _parts = State(initialValue: parts)
        _model = State(initialValue: parts.model)
        _composerSession = State(initialValue: parts.composerSession)
        _follow = State(initialValue: parts.follow)
        _attachmentPicker = State(initialValue: parts.attachmentPicker)
        _botToolsModel = State(initialValue: nil)
        autoStartVoice = false
        autoStartCamera = false
        allowsMutations = false
        onOpenChat = nil
        pinnedOwner = nil
        screen = nil
    }
#endif

    private var workspace: AidenWorkspace? {
        model.ownerWorkspace
    }

    /// Opens Git review under the latest run's edits: a workspace chat with a
    /// folder on a Mac that shares Git, between runs. Once the Mac reports a
    /// clean working tree the row has nothing left to offer and goes.
    private var runChangesActions: AidenRunChangesActions? {
        guard coordinator != nil, model.chat.botId == nil, workspace?.hasFolder == true,
              !model.isStreaming, workspace?.git?.uncommitted != 0,
              let capabilities = model.ownerServer?.capabilities, capabilities.contains(.gitRead) else { return nil }
        return AidenRunChangesActions(onReview: { showsRunGit = true })
    }

    /// `./relative` links open the chat's workspace file only in a workspace
    /// chat with a folder. The agent's `relativePath` is relative to that same
    /// folder (also for a managed worktree, which is its own workspace).
    private var opensWorkspaceFileLinks: Bool {
        model.chat.botId == nil && workspace?.hasFolder == true
    }

    private var botToolsSessionIdentity: AidenBotChatToolsSessionIdentity? {
        guard let coordinator, let pinnedOwner else { return nil }
        return AidenBotChatToolsSessionIdentity(coordinator: coordinator, owner: pinnedOwner)
    }

    private var botPrimarySupportsImages: Bool? {
        guard let bot = botToolsModel?.bot,
              let selection = bot.modelSelection,
              let catalog = botToolsModel?.catalog else { return nil }
        return catalog.model(
            providerId: selection.providerId,
            modelId: selection.modelId
        )?.supportsImages
    }

    private var effectiveAllowsMutations: Bool {
        guard let botToolsModel else { return allowsMutations }
        return allowsMutations && botToolsModel.bot?.health == .ready
    }

    private var presentationStyle: AidenChatPresentationStyle {
        AidenChatPresentationStyle(chat: model.chat)
    }

    var body: some View {
        chatLifecycleStack
    }

    private var chatConfiguredStack: some View {
        chatStack
        .background { chatBackground }
        .onChange(of: effectiveAllowsMutations, initial: true) { _, allowed in
            model.setAllowsMutations(allowed)
        }
        .onChange(of: model.ownerConnectionState, initial: true) { _, state in
            guard let state else { return }
            reconnectGrace.update(for: state)
        }
        .task(id: reconnectGraceTaskKey) {
            guard let state = model.ownerConnectionState else { return }
            if let remaining = reconnectGrace.remainingGrace(for: state), remaining > 0 {
                try? await Task.sleep(for: .seconds(remaining))
                guard !Task.isCancelled else { return }
            }
            if reconnectGrace.shouldShowBanner(for: state) {
                reconnectGraceEpoch &+= 1
            }
        }
        .onChange(of: reduceMotion, initial: true) { _, reduce in
            model.setPacesStreamingReveal(!reduce)
        }
        .onChange(of: botToolsModel?.bot?.visionModelSelection, initial: true) { _, selection in
            model.setBotVisionModelSelection(selection)
        }
        .onChange(of: botPrimarySupportsImages, initial: true) { _, supportsImages in
            model.setBotPrimarySupportsImages(supportsImages)
        }
        .onChange(of: model.pendingQuestion?.id) { _, id in
            guard id != nil else { return }
            composerSession.putAwayKeyboard()
            attachmentPicker.dismiss()
        }
        .onChange(of: model.isStreaming) { _, isStreaming in
            guard isStreaming else {
                Task { await model.refreshOwnerWorkspacesAfterRun() }
                return
            }
            attachmentPicker.dismiss()
        }
        .onChange(of: dockContent.keepsComposer) { _, keepsComposer in
            guard !keepsComposer else { return }
            composerSession.putAwayKeyboard()
            attachmentPicker.dismiss()
        }
        .navigationTitle(screenTitle)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar { chatToolbar }
        .aidenPrefersToolbarItems()
        .task(id: backgroundJobsRefreshKey) {
            // Not pushed: read after each reply settles, and every few seconds
            // while something runs or the list is open. Only while the app
            // is in front: a backgrounded app never polls the Mac.
            guard scenePhase == .active else { return }
            await backgroundJobs.refresh(chatId: model.chat.id, transport: backgroundJobsTransport)
            while !Task.isCancelled, backgroundJobsTransport != nil,
                  backgroundJobs.runningCount > 0 || showsBackgroundJobs {
                try? await Task.sleep(for: .seconds(showsBackgroundJobs ? 3 : 10))
                guard !Task.isCancelled else { return }
                await backgroundJobs.refresh(chatId: model.chat.id, transport: backgroundJobsTransport)
            }
        }
        .task(id: newWorktreeRefreshKey) {
            await model.refreshNewWorktreeRepository()
        }
        .task(id: spendingRefreshKey) {
            await spending.refresh(owner: spendingOwner, transport: spendingTransport)
        }
        .task(id: model.draft) {
            // Prefilled draft chats (such as Scheduled Tasks' "Ask Aiden") load
            // their saved draft from disk long before network refresh settles;
            // focus the composer as soon as that draft arrives.
            guard !model.draft.isEmpty, screen?.wantsComposerFocus == true else { return }
            await Task.yield()
            guard !Task.isCancelled else { return }
            consumePendingComposerFocusIfReady()
        }
        .task(id: chatLoadEpoch) {
            // Loads on appear and after each return from the background. A
            // newer epoch cancels an older load still in flight.
            guard scenePhase != .background else { return }
            await model.reload(observeProgress: true)
            guard !Task.isCancelled else { return }
            await Task.yield()
            guard !Task.isCancelled else { return }
            consumePendingComposerFocusIfReady()
        }
        .onChange(of: model.ownerConnectionState) { old, new in
            // A chat opened from its saved copy while connecting reloads once
            // the Mac answers, so the transcript and read state reconcile.
            if new == .connected, old != .connected { chatLoadEpoch &+= 1 }
        }
        .task(id: model.ownerServer?.serverTime) {
            guard scenePhase == .active else { return }
            model.startProgressObservation()
        }
        .task(id: botToolsSessionIdentity) {
            model.readAloud.stop()
            guard let coordinator, let botToolsModel else { return }
            botToolsModel.resetForSessionChange()
            await botToolsModel.load(coordinator: coordinator)
        }
        .environment(\.aidenOpensWorkspaceFileLinks, opensWorkspaceFileLinks)
        .environment(\.openURL, OpenURLAction { url in
            let raw = url.relativeString
            if AidenWorkspaceFileLink.parse(raw) != nil, opensWorkspaceFileLinks {
                workspaceFilePresentation.handle(.open(reference: raw))
                return .handled
            }
            if url.isFileURL || raw.hasPrefix("/") || raw.hasPrefix("./") || raw.hasPrefix("../") || raw.hasPrefix("~/") { return .discarded }
            return AidenLinkOpener.handleOpenURL(url)
        })
    }

    private var chatBackground: some View {
        ZStack(alignment: .top) {
            palette.canvas
            if let botColor = botToolsModel?.bot?.avatar.semantic.recipe.color {
                LinearGradient(
                    colors: [
                        AidenBotTint.wash(botColor, palette: palette, isDark: colorScheme == .dark),
                        palette.canvas,
                    ],
                    startPoint: .top,
                    endPoint: .bottom
                )
                .frame(height: 180)
                .aidenAnimation(.change, value: botColor)
                .allowsHitTesting(false)
                .accessibilityHidden(true)
            }
        }
        .ignoresSafeArea()
    }

    private var chatPresentedStack: some View {
        chatConfiguredStack
        .sheet(isPresented: Binding(
            get: { workspaceFilePresentation.isPresented },
            set: { if !$0 { workspaceFilePresentation.handle(.dismiss) } }
        )) {
            if let coordinator, let workspace {
                NavigationStack {
                    AidenWorkspaceFilesView(
                        coordinator: coordinator,
                        workspace: workspace,
                        owner: model.owner,
                        initialReference: workspaceFilePresentation.reference
                    )
                }
            }
        }
        .sheet(isPresented: $showsRunGit) {
            if let coordinator, let workspace {
                NavigationStack {
                    AidenWorkspaceGitView(
                        coordinator: coordinator,
                        workspace: workspace,
                        context: model.owner
                    )
                }
            }
        }
        .sheet(item: $botSheet) { botSheetContent($0) }
        .sheet(item: $progressSheet) { progressSheet in
            AidenChatProgressSheet(kind: progressSheet, model: model)
        }
        .sheet(isPresented: $showsBackgroundJobs) {
            AidenBackgroundJobsSheet(
                model: backgroundJobs,
                canStop: allowsMutations && model.ownerServer?.capabilities.contains(.chatWrite) == true,
                onStop: { jobId in Task { await backgroundJobs.stop(jobId, transport: backgroundJobsTransport) } }
            )
        }
        .sheet(item: $forkSummaryRequest) { request in
            AidenForkSummarySheet(
                supportsSummary: model.forkAvailability?.supportsSummary == true,
                onForkHere: {
                    performFork(messageID: request.id, action: .forkHere)
                },
                onFork: { focus in
                    performFork(messageID: request.id, action: .forkWithSummary, focus: focus)
                }
            )
        }
        .sheet(isPresented: Binding(
            get: { sessionSheetHandoff.shown != nil },
            set: { if !$0 { _ = sessionSheetHandoff.handle(.closed(then: nil)) } }
        ), onDismiss: runPendingSessionAction) {
            AidenSessionSheet(
                config: sessionSheetConfig,
                actions: AidenSessionActions { action in
                    _ = sessionSheetHandoff.handle(.closed(then: action))
                }
            )
        }
        .alert("Rename chat", isPresented: Binding(
            get: { renamePrompt.isPresented },
            set: { if !$0 { renamePrompt.handle(.dismiss) } }
        )) {
            TextField("Chat title", text: Binding(
                get: { renamePrompt.title },
                set: { renamePrompt.handle(.edit($0)) }
            ))
            Button("Cancel", role: .cancel) { renamePrompt.handle(.dismiss) }
            Button("Save") {
                if let title = renamePrompt.trimmedTitle {
                    Task { await model.rename(to: title) }
                }
                renamePrompt.handle(.dismiss)
            }
            .disabled(renamePrompt.trimmedTitle == nil)
        }
    }

    private var chatTasksAndAlertsStack: some View {
        chatPresentedStack
        .task(id: simulatorRefreshKey) {
            // Once when the chat opens, again after each return to the
            // foreground (chatLoadEpoch) and when the viewer closes. No polling.
            guard scenePhase != .background else { return }
            await simulators.refresh(client: model.simulatorsClient, chatId: model.chat.id)
        }
        .fullScreenCover(item: $simulatorViewer, onDismiss: {
            simulatorRefreshEpoch &+= 1
        }) { viewer in
            AidenSimulatorViewer(model: viewer)
        }
        .fullScreenCover(item: $pendingAttachmentPreview) { selection in
            let previewable = model.pendingAttachments
                .filter { $0.kind == .image }
                .map {
                    AidenMessageAttachment(
                        id: $0.id,
                        name: $0.name,
                        mimeType: $0.mimeType,
                        kind: $0.kind,
                        size: $0.size
                    )
                }
            if !previewable.isEmpty {
                AidenAttachmentGalleryView(
                    attachments: previewable,
                    initialAttachmentID: selection.id,
                    loadData: { attachment in
                        guard let ref = model.pendingAttachments.first(where: { $0.id == attachment.id }) else {
                            return nil
                        }
                        return await model.pendingAttachmentImageData(for: ref)
                    }
                )
            }
        }
        .fullScreenCover(isPresented: $showsPairing) {
            if let coordinator {
                AidenPairingView(
                    coordinator: coordinator,
                    onClose: { showsPairing = false },
                    onPaired: { showsPairing = false }
                )
            }
        }
        .sheet(isPresented: $showsModelPickerFromRecovery) {
            AidenModelPickerSheet(model: model)
                .frame(idealWidth: 400, idealHeight: 560)
                .presentationCompactAdaptation(.sheet)
        }
        .task(id: model.chat.forkedFrom?.chatId) {
            await model.resolveForkSource()
        }
        .task(id: model.chat.forkedFrom?.summary?.state) {
            await model.observePendingForkSummary()
        }
        .alert("Aiden On The Go", isPresented: Binding(
            get: { model.presentedError != nil || model.readAloud.errorMessage != nil },
            set: { if !$0 { model.presentedError = nil; model.readAloud.errorMessage = nil } }
        )) {
            if onOpenChat != nil, model.offersContinueInNewChat {
                Button("Continue in a New Chat") {
                    model.presentedError = nil
                    model.continueInNewChatError = nil
                    isChoosingContinueWorkspace = true
                }
            }
            Button("OK", role: .cancel) { model.presentedError = nil; model.readAloud.errorMessage = nil }
        } message: {
            Text(model.presentedError ?? model.readAloud.errorMessage ?? "The operation could not be completed.")
        }
        .sheet(isPresented: $isChoosingContinueWorkspace, onDismiss: {
            model.continueInNewChatError = nil
        }) {
            AidenContinueInNewChatSheet(
                workspaces: model.continueInNewChatWorkspaces,
                isContinuing: model.isContinuingInNewChat,
                errorMessage: model.continueInNewChatError,
                onCancel: { isChoosingContinueWorkspace = false },
                onChoose: performContinueInNewChat(workspaceID:)
            )
        }
    }

    private var chatLifecycleStack: some View {
        chatTasksAndAlertsStack
        .environment(\.aidenChatScreen, screen)
        // `/server` can grant the slider after the catalog loaded.
        .onChange(of: model.agentSlider != nil) { model.reconcileAgentSliderAvailability() }
        .aidenBotDeleteConfirmation(
            isPresented: $isConfirmingBotDelete,
            botName: botToolsModel?.bot?.name ?? model.chat.title
        ) {
            deleteBotFromChat()
        }
        .onAppear {
            screen?.appeared()
            parts.screenAppeared(rowFrameScreen)
            model.setViewPresent(true)
            model.setHapticsActive(true)
            model.setChatForegrounded(true)
            model.setSceneActive(scenePhase == .active)
            if scenePhase == .background { _ = sceneRefreshGate.transition(to: .background) }
        }
        .task {
            // Consumed even when it can't open now, so a later remount never
            // surprises the person with the camera.
            model.startCameraForLaunch(if: autoStartCamera) {
                guard scenePhase == .active else { return }
                openCameraForLaunch()
            }
        }
        .onChange(of: model.readAloudCandidateID) { _, candidate in
            if let active = model.readAloud.activeMessageID, active != candidate { model.readAloud.stop() }
        }
        .onChange(of: scenePhase) { _, phase in
            model.setSceneActive(phase == .active)
            if phase != .active {
                model.readAloud.stop()
            }
            if AidenVoiceCaptureLifecyclePolicy.shouldDiscardRecording(for: phase) {
                composerSession.stopVoice()
            }
            switch sceneRefreshGate.transition(to: phase) {
            case .refresh:
                chatLoadEpoch &+= 1
            case .resume:
                model.startProgressObservation()
            case .suspend:
                model.stopProgressObservation()
                // The return to the foreground reloads and re-arms it.
                model.stopVisualSnapshotRefresh()
            case .none:
                // `.inactive` is transient; progress keeps streaming.
                break
            }
        }
        .onReceive(NotificationCenter.default.publisher(for: .aidenStopDictationForReadAloud)) { _ in
            composerSession.stopVoice()
        }
#if DEBUG
        .onAppear {
            if AidenDemoStagedAttachment.isRequested { model.pendingAttachments = [AidenDemoStagedAttachment.reference] }
        }
#endif
        .preference(key: AidenChatHoldsAttachmentsKey.self, value: composerSession.holdsAttachments)
        .onDisappear {
            let hidden = { [model, composerSession] in
                Task { await model.saveDraftNow() }
                model.setViewPresent(false)
                // A real leave closes the slider; a Duo fold keeps it open.
                model.isAgentSliderPresented = false
                model.readAloud.stop()
                model.setHapticsActive(false)
                model.setChatForegrounded(false)
                model.stopProgressObservation()
                composerSession.stopVoice()
            }
            let left = { [attachmentPicker, composerSession] in
                attachmentPicker.reset()
                composerSession.discardAttachments()
            }
            // A screen the shell keeps knows whether this is its containers
            // being swapped or the reader leaving (`AidenChatScreen`).
            if let screen {
                screen.disappeared(hidden: hidden, left: left)
            } else {
                hidden()
                left()
            }
        }
    }

    private var chatStack: some View {
        AidenTranscriptScaffold(dock: dock, showsMachineSubtitle: !showsTitleCapsule) { transcript }
            // A Bot's name hangs under its avatar in the bar. Always applied,
            // empty elsewhere, so the transcript isn't rebuilt when it loads.
            .safeAreaBar(edge: .top, spacing: 0) { stackedBotTitle }
            .aidenAttachmentOverlay(
                picker: attachmentPicker,
                session: composerSession,
                coordinateSpaceName: AidenChatAttachmentCoordinateSpace.name,
                attachmentCapacity: attachmentCapacity,
                canChoosePhotos: model.acceptsImageAttachments,
                isBotChat: model.chat.isBotChat,
                isBusy: attachmentControlsAreBusy,
                allowedContentTypes: allowedAttachmentContentTypes,
                attachmentMenuRestoresFocus: true,
                onUnavailableBotPhotos: { model.requestBotVisionSetup() },
                onCaptureCameraPhoto: commitCapturedPhoto,
                onCommitPhotos: commitSelectedPhotos,
                onPickQuickPhoto: commitQuickPhoto,
                onImportFiles: { urls in
                    model.stageAndUploadAttachments(urls.map(AidenAttachmentStageItem.fileURL))
                },
                onFileImportError: { _ in
                    model.presentedError = String(localized: "One selected attachment could not be added. Other attachments are still ready to send.")
                }
            )
    }

    private var transcript: some View {
        ScrollViewReader { proxy in
            ScrollView {
                messageList(proxy)
                    .aidenReadableColumn()
                    .environment(\.aidenLiveVisualSlots, parts.liveVisualSlots)
                    .coordinateSpace(.named(AidenTranscriptRowSpace.name))
                    .background {
                        AidenChatScrollObserver(
                            onFollowEvent: { event in
                                switch event {
                                case .userScrollBegin, .userDragBegan:
                                    isSendScrollInFlight = false
                                default:
                                    break
                                }
                                follow.handle(event)
                            },
                            onMetrics: { follow.updateMetrics($0) }
                        )
                        AidenBackSwipeGate()
                    }
            }
            .defaultScrollAnchor(
                AidenChatScrollPolicy.initialTranscriptAnchor,
                for: .initialOffset
            )
            .defaultScrollAnchor(
                AidenChatScrollPolicy.sizeChangeAnchor(shouldFollowLatest: follow.isFollowing),
                for: .sizeChanges
            )
            .scrollDismissesKeyboard(.interactively)
            .onScrollPhaseChange { _, phase, context in
                // Only the reader moves the reading place, not a layout pass
                // on the way back to it.
                guard phase == .idle, !follow.holdsPlace else { return }
                parts.readingPlace = follow.isFollowing ? nil : place(in: context.geometry) ?? parts.readingPlace
            }
            .onChange(of: follow.isFollowing) { _, following in
                if following { parts.readingPlace = nil }
            }
            // A rebuilt screen (an iPhone Duo opening or closing) starts at
            // the latest, and a resized one keeps its offset over reflowed
            // rows. Either way the reader goes back to their place, and again
            // each time the rows' height changes as they measure, until they
            // scroll or ask for the latest (`AidenTranscriptFollowController.holdsPlace`).
            // Whatever size the rows settle at, they settle at the place.
            .onAppear { startReturningToReadingPlace(proxy) }
            .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { _ in
                startReturningToReadingPlace(proxy)
            }
            .onScrollGeometryChange(for: CGSize.self) { $0.contentSize } action: { _, _ in
                guard follow.holdsPlace else { return }
                returnToReadingPlace(proxy)
            }
            // The part the transcript shows, clear of the bars and the
            // composer over it. The container is already that part: its
            // height leaves out the content insets (iOS 27.1, iPhone Duo
            // closed: 318 points of a 678-point screen with 82 and 277 of
            // insets), so taking them off again would leave it negative.
            .onScrollGeometryChange(for: CGFloat.self) { geometry in
                geometry.containerSize.height
            } action: { _, height in
                parts.visibleHeight = height
                // The anchor depends on this height too.
                if follow.holdsPlace { returnToReadingPlace(proxy) }
            }
            .onScrollGeometryChange(for: Bool.self) { geometry in
                let distanceFromTop = geometry.contentOffset.y + geometry.contentInsets.top
                return AidenHistoryPagingPolicy.shouldPrefetchEarlier(
                    distanceFromTop: distanceFromTop,
                    viewportHeight: geometry.containerSize.height,
                    contentHeight: geometry.contentSize.height,
                    hasOlderMessages: model.hasOlderMessages,
                    isLoading: model.isLoadingEarlierMessages,
                    hasError: model.earlierMessagesError != nil,
                    isFollowingLatest: follow.isFollowing
                )
            } action: { _, shouldPrefetch in
                if shouldPrefetch {
                    loadEarlierMessages(isAutomatic: true)
                }
            }
            .aidenReportsTranscriptFit(to: follow)
            .aidenKeepsPlaceOnPrepend(anchorID: $keptPlaceID, proxy: proxy)
            .aidenOnComposerInsetChange {
                guard follow.isFollowing, !follow.holdsPlace else { return }
                followLatest(proxy, animated: false)
            }
            .gesture(AidenTranscriptTap {
                composerSession.putAwayKeyboard()
                // A beat later, so a message or footer that took the same tap
                // has had its say, in whichever order UIKit asked them.
                DispatchQueue.main.asyncAfter(deadline: .now() + 0.05) {
                    revealFooter { $0.tapTranscript() }
                }
            })
            .background {
                // A leaf reads the per-tick trigger, so a reveal tick re-snaps
                // a following reader without re-running this screen.
                AidenStreamingFollowTrigger(trigger: { model.streamingScrollTrigger }) {
                    followLatest(proxy, animated: false)
                }
            }
            .overlay(alignment: .bottom) {
                if follow.showsJumpButton {
                    AidenChatJumpToLatestButton {
                        jumpToLatest(proxy)
                    }
                    .padding(.bottom, 10)
                    .transition(reduceMotion ? .opacity : .opacity.combined(with: .scale(scale: 0.96, anchor: .bottom)))
                }
            }
            .animation(
                follow.showsJumpButton ? AidenMotion.fade.animation(reduceMotion: reduceMotion) : nil,
                value: follow.showsJumpButton
            )
            .onAppear { follow.setStreaming(model.isStreaming) }
            .onChange(of: model.isStreaming) { _, streaming in
                follow.setStreaming(streaming)
            }
            .onChange(of: model.explicitSendCount) { _, _ in
                sendScrollToLatest(proxy)
            }
            .onChange(of: model.chat.messages.count) { _, _ in
                followLatest(proxy, animated: false)
            }
            .onChange(of: model.pendingApproval?.id) { _, approvalID in
                guard approvalID != nil else { return }
                composerSession.putAwayKeyboard()
                followLatest(proxy, animated: true)
            }
        }
    }

    private var newestIdleAssistantID: String? {
        guard !model.isStreaming,
              !model.isStarting,
              !model.isRestoringStream,
              model.activeStreamID == nil,
              !model.foreignRunIsLive,
              !model.isReadOnlyPresentation else { return nil }
        guard let last = model.chat.messages.last, last.role == .assistant else { return nil }
        return last.id
    }

    private var canSwitchModelFromRecovery: Bool {
        model.showsComposerModelControl
            && !model.isReadOnlyPresentation
            && (model.agentSliderState != nil || !model.visibleProviders.isEmpty)
    }

    private func openModelSwitcherForRecovery() {
        if model.agentSliderState != nil {
            model.isAgentSliderPresented = true
        } else if !model.visibleProviders.isEmpty {
            showsModelPickerFromRecovery = true
        }
    }

    private func openWorkspaceFileURL(_ url: URL) {
        let raw = url.relativeString
        guard opensWorkspaceFileLinks, AidenWorkspaceFileLink.parse(raw) != nil else { return }
        workspaceFilePresentation.handle(.open(reference: raw))
    }

    private func messageList(_ proxy: ScrollViewProxy) -> some View {
        AidenTranscriptRowStack(
            spacing: 0,
            bottomAnchorID: AidenChatScrollPolicy.transcriptBottomAnchorID,
            // A group that opens or closes changes height under a reader who is
            // following the end, and that would push the line they tapped away.
            onGroupToggle: { [follow] in follow.handle(.userScrollBegin) }
        ) {
            if let forkLabel = model.forkSource.label {
                AidenChatForkLineageRow(label: forkLabel)
                    .padding(.bottom, AidenSpacing.m)
            }
            if model.hasOlderMessages || model.earlierMessagesError != nil {
                AidenEarlierMessagesHeader(
                    isLoading: model.isLoadingEarlierMessages,
                    errorMessage: model.earlierMessagesError,
                    onLoadEarlier: { loadEarlierMessages(isAutomatic: false) }
                )
                .padding(.bottom, AidenSpacing.m)
            }
            // Settled rows live in a child view whose `==` checks `messagesRevision`
            // in O(1), so per-token liveText updates never re-diff finished messages.
            AidenSettledMessageRows(
                model: model,
                chat: model.chat,
                messagesRevision: model.messagesRevision,
                presentationStyle: presentationStyle,
                readAloudCandidateID: model.readAloudCandidateID,
                readAloudActiveID: model.readAloud.activeMessageID,
                revealedFooterID: footerReveal.shownID,
                onTapMessage: { messageID in revealFooter { $0.tapMessage(messageID) } },
                onTouchFooter: { revealFooter { $0.touchFooter() } },
                renderIDs: model.messageRenderIDs,
                imageArrivalRevealIDs: model.imageArrivalRevealGenerationIDs,
                sentArrivalIDs: model.sendArrival.activeIDs,
                onSendArrivalCompleted: { id in
                    model.scheduleSendArrivalCompletion(
                        id,
                        delay: reduceMotion ? .milliseconds(180) : .milliseconds(350)
                    )
                },
                newestIdleAssistantID: newestIdleAssistantID,
                onTryAgain: model.canSendRecoveryContinue ? { Task { await model.sendRecoveryContinue() } } : nil,
                onSwitchModel: canSwitchModelFromRecovery ? { openModelSwitcherForRecovery() } : nil,
                onOpenFile: opensWorkspaceFileLinks ? { openWorkspaceFileURL($0) } : nil,
                appControlsAvailable: model.canReadAppControls,
                appControlsCanRespond: model.canRespondAppControls,
                onAskAbout: model.isReadOnlyPresentation ? nil : { selection in
                    if model.askAbout(selection) { composerSession.raiseKeyboard() }
                },
                forkAvailability: onOpenChat == nil ? nil : model.forkAvailability,
                onFork: onOpenChat == nil ? nil : { messageID, action in
                    if action == .forkWithSummary {
                        forkSummaryRequest = AidenForkSummaryRequest(id: messageID)
                    } else {
                        performFork(messageID: messageID, action: action)
                    }
                },
                canSettleForkSummary: model.canSettleForkSummary,
                isSettlingForkSummary: model.isSettlingForkSummary,
                visualViewerAvailable: model.supportsVisualViewer,
                onVisualPrompt: model.isReadOnlyPresentation ? nil : { (prompt: String) -> Void in
                    _ = model.appendVisualPrompt(prompt)
                },
                browserRecordingsAvailable: model.supportsBrowserRecordings,
                runChangesActions: runChangesActions,
                onRowFrame: { [parts, rowFrameScreen] id, frame in
                    // The place's row measured at a new height after the
                    // reader was brought back: bring them back again, or an
                    // anchor worked out for the old height lands elsewhere.
                    if parts.setRowFrame(frame, for: id, from: rowFrameScreen), follow.holdsPlace {
                        returnToReadingPlace(proxy)
                    }
                }
            )
            .equatable()
            if model.showsLiveResponse {
                AidenLiveResponseView(model: model, presentationStyle: presentationStyle)
                    .id(model.activeStreamID ?? model.foreignRun?.runId ?? "live-response")
                    .padding(.top, model.chat.messages.isEmpty ? 0 : (presentationStyle == .botMessages ? 3 : AidenSpacing.xxl))
            }
        }
        .padding(.horizontal, AidenSpacing.xl)
        .padding(.top, 28)
    }

    /// Shows or hides a message footer with a short fade, or at once under Reduce Motion.
    private func revealFooter(_ change: (inout AidenMessageFooterReveal) -> Void) {
        var next = footerReveal
        change(&next)
        guard next.shownID != footerReveal.shownID else {
            footerReveal = next
            return
        }
        withAidenMotion(.fade, reduceMotion: reduceMotion) { footerReveal = next }
    }

    private func performFork(messageID: String, action: AidenChatForkMenuAction, focus: String = "") {
        guard let onOpenChat else { return }
        Task { @MainActor in
            guard let forked = await model.fork(
                messageId: messageID,
                action: action,
                summaryFocus: focus
            ) else { return }
            // The fork lives on this chat's machine, and goes on opening there.
            onOpenChat(forked)
        }
    }

    private func performContinueInNewChat(workspaceID: String) {
        guard let onOpenChat else { return }
        Task { @MainActor in
            guard let continued = await model.continueInNewChat(workspaceId: workspaceID) else { return }
            isChoosingContinueWorkspace = false
            // The new chat lives on this chat's machine, and opens there.
            onOpenChat(continued)
        }
    }

    private var simulatorRefreshKey: String {
        "\(model.chat.id)|\(chatLoadEpoch)|\(simulatorRefreshEpoch)|\(model.offersSimulators)"
    }

    /// Revision 47: a Workspace chat's total, or a Bot chat's month.
    private var spendingOwner: AidenSpendingOwner {
        model.chat.botId.map(AidenSpendingOwner.bot) ?? .chat(model.chat.id)
    }

    private var spendingTransport: AidenSpendingTransport? { model.spendingTransport }

    private var backgroundJobsTransport: AidenBackgroundJobTransport? { model.backgroundJobsTransport }

    private var backgroundJobsRefreshKey: String {
        [
            model.chat.id,
            model.owner.instanceId,
            String(model.ownerServer?.capabilities.contains(.chatJobs) == true),
            String(model.isStreaming),
            String(model.chat.messages.count),
            String(chatLoadEpoch),
            String(showsBackgroundJobs),
            String(scenePhase == .active),
        ].joined(separator: "|")
    }

    /// Revision 53: New worktree sits beside the composer's chips until the
    /// chat's first message, and stays hidden while that message is on its way.
    private var showsNewWorktreeChip: Bool {
        allowsMutations && model.offersNewWorktree && !model.isSettingUpWorktree
    }

    private var newWorktreeRefreshKey: String {
        [
            model.chat.id,
            model.chat.workspaceId,
            model.owner.instanceId,
            String(model.ownerServer?.capabilities.contains(.chatNewWorktree) == true),
        ].joined(separator: "|")
    }

    /// Re-read after each reply settles and after a send the Mac refused.
    private var spendingRefreshKey: String {
        [
            model.chat.id,
            model.owner.instanceId,
            String(model.ownerServer?.supportsSpendingLimits == true),
            String(model.isStreaming),
            String(model.chat.messages.count),
            model.sendRecoveryMessage ?? "",
        ].joined(separator: "|")
    }

    private var dockContent: AidenDockContent { .resolve(model.dockInput) }

    private var reconnectGraceTaskKey: String {
        "\(String(describing: model.ownerConnectionState))|\(reconnectGrace.connectingSince ?? -1)|\(reconnectGrace.isManualRetry)|\(scenePhase == .active)"
    }

    private var dockBanner: AidenDockBannerModel? {
        _ = reconnectGraceEpoch
        guard !model.isOwnerRevoked, let state = model.ownerConnectionState else { return nil }
        return AidenDockBannerModel(
            state: state,
            machineName: model.ownerMachineName,
            gracePolicy: reconnectGrace
        )
    }

    private func handleDockBannerAction(_ action: AidenDockBannerModel.Action) {
        switch action {
        case .retry:
            reconnectGrace.update(for: .connecting, manualRetry: true)
            reconnectGraceEpoch &+= 1
            guard let connection = coordinator?.hosts.connection(for: model.owner.instanceId),
                  !connection.isConnectInFlight else { return }
            Task { await connection.connect(timeout: 30) }
        case .pairAgain:
            showsPairing = true
        }
    }

    private func consumePendingComposerFocusIfReady() {
        guard scenePhase == .active,
              dockContent.keepsComposer,
              effectiveAllowsMutations,
              !model.isReadOnlyPresentation,
              model.pendingQuestion == nil else { return }
        if screen?.takeComposerFocus() == true {
            composerSession.raiseKeyboard()
        }
    }

    /// The chat's composer and question card each hold their own Stop.
    private var dock: AidenChatDock {
        AidenChatDock(
            content: dockContent,
            session: composerSession,
            config: AidenComposerView.config(
                for: model,
                placeholder: botToolsModel?.bot.map { "Ask \($0.name)" } ?? "Message Aiden"
            ),
            actions: AidenDockActions(),
            slots: AidenDockSlots(
                above: {
                    dockNotices.disabled(model.isReadOnlyPresentation)
                },
                footer: {
                    if let notice = model.revokedMachineNotice {
                        AidenRevokedMachineNoticeRow(notice: notice) { dismissChat() }
                    }
                },
                question: { _ in
                    if let question = model.pendingQuestion {
                        AidenQuestionCard(
                            model: model,
                            prompt: question,
                            onSubmit: { request in
                                Task {
                                    await model.respondToQuestion(
                                        request,
                                        promptID: question.id,
                                        idempotencyKey: UUID()
                                    )
                                }
                            }
                        )
                        .disabled(!model.isConnected || model.isReadOnlyPresentation || model.isRespondingToQuestion || model.isStopping)
                        .id(question.id)
                    }
                },
                composer: { config in
                    AidenComposerView(
                        model: model,
                        session: composerSession,
                        autoStartVoice: autoStartVoice,
                        attachmentPicker: attachmentPicker,
                        canToggleAttachments: canToggleAttachmentPicker,
                        onToggleAttachmentPicker: toggleAttachmentPicker,
                        onLongPressAttachmentButton: canQuickPickPhotos ? openQuickPhotos : nil,
                        onPreviewPendingAttachment: { attachment in
                            guard attachment.kind == .image else { return }
                            pendingAttachmentPreview = AidenAttachmentGallerySelection(id: attachment.id)
                        },
                        placeholder: config.placeholder
                    )
                    .disabled(model.isReadOnlyPresentation)
                }
            ),
            banner: dockBanner,
            onBannerAction: handleDockBannerAction
        )
    }

    /// What the chat keeps above the composer, whatever is in its place.
    @ViewBuilder
    private var dockNotices: some View {
        if let current = spending.spending, allowsMutations {
            AidenSpendingNotice(
                spending: current,
                botName: nil,
                isAllowing: spending.isAllowing,
                canAllow: model.ownerServer?.capabilities.contains(model.chat.isBotChat ? .botWrite : .chatWrite) == true,
                errorMessage: spending.errorMessage,
                onAllowMore: { Task { await spending.allowMore(transport: spendingTransport) } }
            )
        }
        if let message = model.sendRecoveryMessage {
            VStack(alignment: .leading, spacing: AidenSpacing.s) {
                Text(message)
                    .aidenType(.control)
                    .foregroundStyle(palette.foreground)
                    .accessibilityAddTraits(.updatesFrequently)
                HStack(spacing: AidenSpacing.s) {
                    Button("Retry message") { Task { await model.send(retry: true) } }
                        .buttonStyle(AidenCapsuleButtonStyle(kind: .primary))
                        .disabled(!model.canRetrySend)
                    Button("I checked — dismiss") { Task { await model.discardPendingSend() } }
                        .buttonStyle(AidenCapsuleButtonStyle(kind: .soft))
                }
            }
            .padding(.horizontal, AidenSpacing.xs)
            .padding(.bottom, AidenSpacing.xs)
            .transition(.opacity)
        }
        if model.isSettingUpWorktree {
            AidenNewWorktreeSetupRow { model.cancelWorktreeSetup() }
                .transition(.opacity)
        }
        if simulators.deviceCount > 0 || showsNewWorktreeChip {
            VStack(alignment: .leading, spacing: 0) {
                if simulators.deviceCount > 0 {
                    AidenSimulatorDeviceButton(count: simulators.deviceCount) {
                        simulatorViewer = simulators.makeViewer(client: model.simulatorsClient)
                    }
                }
                if showsNewWorktreeChip {
                    AidenNewWorktreeChip(isOn: $model.startsInNewWorktree)
                        .disabled(model.isStarting)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, AidenSpacing.xs)
        }
        AidenDockActivitySummaryLine(
            summary: AidenDockActivitySummary.resolve(
                taskProgress: model.taskProgress,
                agentRoster: model.agentRoster,
                canReadTasks: model.canReadTaskProgress,
                canReadAgents: model.canReadAgentRoster,
                taskIsStale: model.isTaskProgressStale,
                agentIsStale: model.isAgentRosterStale,
                isRunning: model.isStreaming,
                runningBackgroundJobs: backgroundJobs.runningCount
            ),
            taskProgress: model.taskProgress,
            openTasks: { progressSheet = .tasks },
            openAgents: { progressSheet = .agents },
            openBackgroundJobs: {
                backgroundJobs.haptics = coordinator?.haptics
                showsBackgroundJobs = true
            }
        )
        if let notice = model.macOnlyAgentNotice {
            Text(notice)
                .font(.footnote)
                .foregroundStyle(palette.secondary)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, 4)
        }
    }

    private var attachmentCapacity: Int {
        AidenAttachmentPickerPolicy.availableCapacity(
            pendingCount: model.pendingAttachments.count + model.stagingAttachments.count
        )
    }

    private var attachmentControlsAreBusy: Bool {
        !model.isConnected || !canToggleAttachmentPicker
    }

    private var canToggleAttachmentPicker: Bool {
        AidenAttachmentPickerPolicy.canPresent(
            isReadOnly: model.isReadOnlyPresentation,
            isStreaming: model.isStreaming,
            isUploading: model.isUploadingAttachment,
            isPreparing: model.isPreparingAttachments || !model.stagingAttachments.isEmpty,
            capacity: attachmentCapacity
        )
    }

    private var canQuickPickPhotos: Bool {
        canToggleAttachmentPicker && model.isConnected && model.acceptsImageAttachments
    }

    private var allowedAttachmentContentTypes: [UTType] {
        let textTypes: [UTType] = [.plainText, .sourceCode, .json, .xml, .commaSeparatedText]
        return model.acceptsImageAttachments ? [.image] + textTypes : textTypes
    }

    private func toggleAttachmentPicker() {
        guard canToggleAttachmentPicker else { return }
        if attachmentPicker.isPresented {
            attachmentPicker.dismiss()
        } else {
            attachmentPicker.openMenu()
        }
    }

    private func openQuickPhotos() {
        guard canQuickPickPhotos else { return }
        if model.chat.isBotChat && !model.acceptsImageAttachments {
            model.requestBotVisionSetup()
            return
        }
        guard model.acceptsImageAttachments else { return }
        attachmentPicker.openQuickPhotos()
    }

    private func openCameraForLaunch() {
        guard canToggleAttachmentPicker, model.acceptsImageAttachments else { return }
        attachmentPicker.beginShowingCamera()
    }

    private func commitQuickPhoto(_ selection: AidenQuickPhotoSelection) {
        attachmentPicker.dismiss()
        guard !attachmentControlsAreBusy, attachmentCapacity > 0,
              model.acceptsImageAttachments else { return }
        model.stageAndUploadAttachments([.quickPhoto(selection)])
    }

    private func commitSelectedPhotos() {
        guard !attachmentControlsAreBusy else { return }
        let commit = attachmentPicker.beginCommit(pendingCount: model.pendingAttachments.count)
        guard let commit else { return }

        let items = commit.assets.map(AidenAttachmentStageItem.photoAsset)
        let preparation = model.stageAndUploadAttachments(items)
        guard let preparation else {
            attachmentPicker.finishCommit(commit.id)
            return
        }
        Task { @MainActor in
            await preparation.value
            attachmentPicker.finishCommit(commit.id)
        }
    }

    private func commitCapturedPhoto(_ data: Data) {
        guard !attachmentControlsAreBusy, attachmentCapacity > 0,
              model.acceptsImageAttachments else { return }
        attachmentPicker.dismiss()
        model.stageAndUploadAttachments([.cameraCapture(data)])
    }

    /// A Bot's header pill takes the title's place in a bar along the top. A
    /// side rail can't hold it, so there the title names the Bot.
    private var screenTitle: String {
        guard presentationStyle == .botMessages else { return model.chat.displayTitle }
        return botToolsModel?.bot?.name ?? model.chat.title
    }

    /// Whether the bar holds the title capsule, which names the machine itself.
    private var showsTitleCapsule: Bool {
        coordinator != nil && (botToolsModel != nil || model.chat.botId == nil)
    }

    /// The chat header: for Bots, the face in the middle and More on the right;
    /// for Workspace chats, a centred glass title capsule in the navigation bar
    /// whose tap opens the chat's native actions menu (no trailing avatar or
    /// ellipsis button).
    @ToolbarContentBuilder
    private var chatToolbar: some ToolbarContent {
        if let coordinator, let botToolsModel {
            ToolbarItem(placement: .principal) {
                botAvatarHeader(coordinator: coordinator, model: botToolsModel)
            }
            ToolbarItem(placement: .topBarTrailing) { sessionSheetButton }
        } else if model.chat.botId == nil, coordinator != nil {
            ToolbarItem(placement: .principal) {
                workspaceTitleMenu
            }
            .sharedBackgroundVisibility(.hidden)
        }
    }

    /// What the agent is doing, or where the chat lives.
    private var workspaceTitleStatus: AidenChatTitleStatus? {
        let lastFailed = !model.isStreaming
            && model.chat.messages.last(where: { $0.role == .assistant })?.outcome?.status == .failed
        let liveStart = model.isStreaming
            ? AidenTurnElapsed.liveStart(timeline: model.activityTimeline, messages: model.chat.messages)
            : nil
        return AidenChatTitleStatus.workspace(
            isStreaming: model.isStreaming,
            streamState: model.streamState,
            hasPendingQuestion: model.pendingQuestion != nil,
            lastOutcomeFailed: lastFailed,
            liveStart: liveStart,
            runningToolName: model.tools.last(where: { $0.status == nil })?.name,
            hasLiveText: !model.liveText.isEmpty,
            workspaceName: workspace.flatMap { $0.noWorkspace ? nil : $0.name },
            branch: workspace?.branchName,
            machine: conversationMachine
        )
    }

    /// Centred glass title capsule for Workspace chats; tapping it opens the
    /// chat's native actions menu (including chats without a folder).
    private var workspaceTitleMenu: some View {
        AidenChatTitleMenu(
            title: model.chat.displayTitle,
            status: workspaceTitleStatus,
            accessibilityHint: String(localized: "Opens chat options"),
            config: sessionSheetConfig,
            actions: AidenSessionActions { runSessionAction($0) }
        )
    }

    private var sessionSheetButton: some View {
        Button {
            _ = sessionSheetHandoff.handle(.opened(true))
        } label: {
            // A title as well as the symbol, for the side rail's overflow.
            Label("More", systemImage: AidenChromeSymbols.overflowMenu)
                .font(.body.weight(.semibold))
                .contentShape(Circle())
        }
        .buttonBorderShape(.circle)
    }

    private var sessionSheetConfig: AidenSessionSheetConfig {
        let canReadAloud = model.readAloudCandidateID != nil
        let isReadingAloud = model.readAloud.activeMessageID != nil
        if let coordinator, let botToolsModel {
            return .botChat(
                title: botToolsModel.bot?.name ?? model.chat.title,
                hasFiles: botToolsModel.fileGrant(coordinator: coordinator, hostAllowsMutations: effectiveAllowsMutations) != nil,
                canDelete: AidenBotDeletion.isAvailable(coordinator: coordinator, machine: pinnedOwner)
                    && botToolsModel.bot != nil,
                canReadAloud: canReadAloud,
                isReadingAloud: isReadingAloud
            )
        }
        return .chat(
            title: model.chat.displayTitle,
            canRename: model.canRename,
            canFork: onOpenChat != nil && model.forkAvailability != nil && model.latestForkableMessageID != nil,
            canReadAloud: canReadAloud,
            isReadingAloud: isReadingAloud,
            hasFiles: workspace?.hasFolder == true
        )
    }

    private func runPendingSessionAction() {
        for effect in sessionSheetHandoff.handle(.left) {
            switch effect {
            case .open(let action):
                runSessionAction(action)
            }
        }
    }

    private func runSessionAction(_ action: AidenSessionAction) {
        switch action {
        case .rename:
            renamePrompt.handle(.begin(title: model.chat.displayTitle))
        case .fork:
            if let messageID = model.latestForkableMessageID {
                forkSummaryRequest = AidenForkSummaryRequest(id: messageID)
            }
        case .readAloud:
            if let messageID = model.readAloud.activeMessageID ?? model.readAloudCandidateID {
                model.toggleReadAloud(messageID)
            }
        case .files:
            if let coordinator, let botToolsModel {
                openBotFiles(coordinator: coordinator, model: botToolsModel)
            } else {
                workspaceFilePresentation.handle(.open(reference: nil))
            }
        case .profile:
            if let coordinator, let botToolsModel {
                openBotProfile(coordinator: coordinator, model: botToolsModel)
            }
        case .delete:
            isConfirmingBotDelete = true
        case .memory, .edit:
            // A durable Bot's own sheet has these; this screen never lists them.
            break
        }
    }

    /// The Bot's name capsule under its avatar, once the Bot's tools are known.
    @ViewBuilder
    private var stackedBotTitle: some View {
        if let coordinator, let botToolsModel {
            AidenChatStackedTitle(capsule: botHeaderPill(coordinator: coordinator, model: botToolsModel))
        }
    }

    /// The Bot's name over what it is doing. Tapping it opens the Profile.
    private func botHeaderPill(
        coordinator: AidenRemoteCoordinator,
        model botModel: AidenBotChatToolsModel
    ) -> AidenChatTitleCapsule {
        AidenChatTitleCapsule(
            title: botModel.bot?.name ?? model.chat.title,
            status: legacyBotTitleStatus(botModel.bot),
            accessibilityHint: "Opens the Bot’s profile",
            settledAvatar: botModel.bot == nil ? nil : settledBotAvatar
        ) {
            openBotProfile(coordinator: coordinator, model: botModel)
        }
    }

    /// A Bot chat opened as a chat runs like a Workspace chat: its live reply
    /// says what it is doing, and otherwise the line says what the Bot is for.
    private func legacyBotTitleStatus(_ bot: AidenBotDetail?) -> AidenChatTitleStatus {
        if model.isStreaming || model.streamState == .waitingForApproval || model.pendingQuestion != nil,
           let live = AidenChatTitleStatus.workspace(
               isStreaming: model.isStreaming,
               streamState: model.streamState,
               hasPendingQuestion: model.pendingQuestion != nil,
               liveStart: model.isStreaming
                   ? AidenTurnElapsed.liveStart(timeline: model.activityTimeline, messages: model.chat.messages)
                   : nil,
               runningToolName: model.tools.last(where: { $0.status == nil })?.name,
               hasLiveText: !model.liveText.isEmpty,
               workspaceName: nil
           ) {
            return live
        }
        return .bot(
            state: nil, statusWord: nil, waitsForYou: false, purpose: bot?.purpose, machine: conversationMachine
        )
    }

    /// The Bot's face in the middle of the bar, over its name; like the name,
    /// it opens the Profile. It plays what the reply is doing; a pending
    /// approval or question waits on the person, as in a Bot chat.
    private func botAvatarHeader(
        coordinator: AidenRemoteCoordinator,
        model botModel: AidenBotChatToolsModel
    ) -> some View {
        AidenChatHeaderAvatar {
            openBotProfile(coordinator: coordinator, model: botModel)
        } avatar: {
            if let bot = botModel.bot {
                AidenBotSettledAvatarState(
                    signal: AidenBotAvatarSignal(
                        stream: model.streamState,
                        isStopping: model.isStopping,
                        awaitingPerson: model.pendingApproval != nil || model.pendingQuestion != nil
                    ),
                    onShownChange: { settledBotAvatar = $0 }
                ) { state in
                    AidenBotCanonicalAvatarView(
                        coordinator: coordinator,
                        machine: pinnedOwner,
                        botID: bot.id,
                        avatar: bot.avatar,
                        name: bot.name,
                        size: AidenChatHeaderAvatar<EmptyView>.size,
                        state: state == .idle ? nil : state
                    )
                }
            } else {
                Circle().fill(palette.raised)
            }
        }
        .accessibilityIdentifier("chat-avatar")
    }

    @ViewBuilder
    private func botSheetContent(_ destination: AidenBotChatSheet) -> some View {
        if let coordinator, let botToolsModel {
            switch destination {
            case .profile(let bot):
                AidenBotProfileView(
                    coordinator: coordinator,
                    machine: pinnedOwner,
                    initialSummary: bot,
                    onChanged: {
                        Task { await botToolsModel.load(coordinator: coordinator) }
                    },
                    onDeleted: {
                        botSheet = nil
                        dismissChat()
                    }
                )
            case .files(let grant):
                NavigationStack {
                    AidenBotConversationFilesView(coordinator: coordinator, grant: grant)
                        .toolbar {
                            ToolbarItem(placement: .cancellationAction) {
                                Button("Done") { botSheet = nil }
                            }
                        }
                }
            }
        }
    }

    private func openBotProfile(
        coordinator: AidenRemoteCoordinator,
        model: AidenBotChatToolsModel
    ) {
        if let bot = model.bot {
            botSheet = .profile(AidenBotSummary(detail: bot))
            return
        }
        Task {
            guard await model.refresh(coordinator: coordinator),
                  let bot = model.bot else { return }
            botSheet = .profile(AidenBotSummary(detail: bot))
        }
    }

    /// Deletes at once (R15): the chat closes and the Bot leaves the Bots
    /// list while the delete goes to its Mac. A refusal brings the Bot back
    /// and the app-wide alert says so, since this chat is gone by then.
    private func deleteBotFromChat() {
        guard let coordinator, let bot = botToolsModel?.bot else { return }
        let botID = bot.id
        let revision = bot.revision
        let machine = pinnedOwner
        coordinator.deleteBotInBackground(
            botID: botID,
            name: bot.name,
            machine: machine,
            operation: { [coordinator] in
                try await AidenBotDeletion.delete(botID: botID, revision: revision, coordinator: coordinator, machine: machine)
            }
        )
        dismissChat()
    }

    private func openBotFiles(
        coordinator: AidenRemoteCoordinator,
        model: AidenBotChatToolsModel
    ) {
        Task {
            guard await model.refresh(coordinator: coordinator),
                  let grant = model.fileGrant(
                      coordinator: coordinator,
                      hostAllowsMutations: effectiveAllowsMutations
                  ) else { return }
            botSheet = .files(grant)
        }
    }

    /// Prepending would otherwise leave the viewport at the same offset over
    /// new content. Once the page is in, name the message that was first, and
    /// the transcript scrolls back to it after the rows above it are laid out
    /// (`aidenKeepsPlaceOnPrepend`). Scrolling in this same turn does nothing:
    /// the stack has not laid out the new rows yet, so the old position still
    /// answers.
    private func loadEarlierMessages(isAutomatic: Bool = false) {
        let anchorID = model.chat.messages.first?.id
        let ticket = follow.placeTicket()
        Task {
            await model.loadEarlierMessages(isAutomatic: isAutomatic)
            guard let anchorID, model.chat.messages.first?.id != anchorID,
                  model.chat.messages.contains(where: { $0.id == anchorID }),
                  // The reader may have jumped to latest, sent, or scrolled while the page loaded.
                  follow.keepsPlace(ticket) else { return }
            keptPlaceID = model.renderID(forMessageID: anchorID)
        }
    }

    /// Where the reader is now, from the rows built: the first row across
    /// the visible top, below the bars, in the content's space.
    private func place(in geometry: ScrollGeometry) -> AidenReadingPlace? {
        let rows = AidenTranscriptRowIdentity.rows(for: model.chat.messages, renderIDs: model.messageRenderIDs)
            .compactMap { row in parts.rowFrames[row.id].map { (id: row.id, frame: $0) } }
        return AidenReadingPlace.at(top: geometry.contentOffset.y + geometry.contentInsets.top, rows: rows)
    }

    /// Scrolls back to where the reader was, once the rows are laid out at
    /// this size. Nothing to do while following the latest.
    private func startReturningToReadingPlace(_ proxy: ScrollViewProxy) {
        // The place is cleared whenever the reader follows the latest, so a
        // place here means they were away from it, whatever a rebuilt scroll
        // view starting at the bottom has told the latch since.
        guard parts.readingPlace != nil else { return }
        follow.handle(.holdPlace)
        returnToReadingPlace(proxy)
    }

    private func returnToReadingPlace(_ proxy: ScrollViewProxy) {
        guard let place = parts.readingPlace, !follow.isFollowing else { return }
        Task { @MainActor in
            await Task.yield()
            guard parts.readingPlace == place, !follow.isFollowing else { return }
            // The place's message was deleted or isn't loaded: nothing to go
            // back to, so follow may turn on at the bottom again.
            guard AidenTranscriptRowIdentity.rows(for: model.chat.messages, renderIDs: model.messageRenderIDs)
                .contains(where: { $0.id == place.rowID }) else {
                parts.readingPlace = nil
                follow.handle(.releasePlace)
                return
            }
            let anchor = place.anchor(rowHeight: parts.rowFrames[place.rowID]?.height, viewHeight: parts.visibleHeight)
            proxy.scrollTo(place.rowID, anchor: anchor)
        }
    }

    /// Jump to latest: re-arms follow, then snaps (while streaming) or animates
    /// (when idle) to the bottom sentinel.
    private func jumpToLatest(_ proxy: ScrollViewProxy) {
        isSendScrollInFlight = false
        follow.scheduleFollowScroll(isUserInitiated: true, animated: true) { animated in
            scrollToBottom(proxy, animated: animated)
        }
    }

    /// Smooth velocity-preserving scroll-to-bottom glide when the user sends a
    /// message (including steering/queued sends while streaming). Marks a send
    /// glide in flight so synchronous message-count and composer-inset follow
    /// triggers in the same turn don't cancel the glide and teleport.
    private func sendScrollToLatest(_ proxy: ScrollViewProxy) {
        sendScrollToken &+= 1
        let token = sendScrollToken
        isSendScrollInFlight = true
        let task = follow.scheduleSendScroll(reduceMotion: reduceMotion) { animation in
            if let animation {
                withAnimation(animation) {
                    proxy.scrollTo(AidenChatScrollPolicy.transcriptBottomAnchorID, anchor: .bottom)
                }
            } else {
                proxy.scrollTo(AidenChatScrollPolicy.transcriptBottomAnchorID, anchor: .bottom)
            }
        }
        Task { @MainActor in
            await task.value
            if sendScrollToken == token {
                isSendScrollInFlight = false
            }
        }
    }

    /// An automatic follow; it does nothing unless follow is latched on and no
    /// send glide is currently in flight.
    private func followLatest(_ proxy: ScrollViewProxy, animated: Bool) {
        guard !isSendScrollInFlight else { return }
        follow.scheduleFollowScroll(isUserInitiated: false, animated: animated) { animated in
            scrollToBottom(proxy, animated: animated)
        }
    }

    private func scrollToBottom(_ proxy: ScrollViewProxy, animated: Bool) {
        let scroll = {
            proxy.scrollTo(AidenChatScrollPolicy.transcriptBottomAnchorID, anchor: .bottom)
        }
        if animated {
            withAidenMotion(.fade, reduceMotion: reduceMotion, scroll)
        } else {
            scroll()
        }
    }
}

func aidenChatIsScrolledAwayFromLatest(
    contentOffsetY: CGFloat,
    containerHeight: CGFloat,
    contentHeight: CGFloat,
    bottomInset: CGFloat,
    threshold: CGFloat = 72
) -> Bool {
    guard containerHeight > 0, contentHeight > containerHeight else { return false }
    let viewportBottom = contentOffsetY + containerHeight
    let contentBottom = contentHeight + max(0, bottomInset)
    return contentBottom - viewportBottom > threshold
}

struct AidenChatJumpToLatestButton: View {
    @Environment(\.accessibilityReduceTransparency) private var reduceTransparency
    @Environment(\.aidenPalette) private var palette
    @ScaledMetric(relativeTo: .body) private var arrowSize: CGFloat = 13

    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Image(systemName: "arrow.down")
                // Grows with the text size, but stays inside the 34 pt circle.
                .font(.system(size: min(arrowSize, 20), weight: .semibold))
                .foregroundStyle(palette.foreground)
                .frame(width: 34, height: 34)
                .contentShape(Circle())
                .modifier(AidenChatJumpToLatestGlassModifier(reduceTransparency: reduceTransparency))
        }
        .buttonStyle(.plain)
        .frame(width: 44, height: 44)
        .contentShape(Rectangle())
        .accessibilityLabel("Jump to latest")
        .accessibilityHint("Scrolls to the newest message")
    }
}

/// Automatic upward history paging policy: triggers when a scrolled-up reader
/// nears within ~2 screens of the top while older messages remain and no fetch
/// or failure is active.
enum AidenHistoryPagingPolicy {
    static let prefetchScreenMultiplier: CGFloat = 2
    static let spinnerDelay: Duration = .milliseconds(400)

    static func shouldPrefetchEarlier(
        distanceFromTop: CGFloat,
        viewportHeight: CGFloat,
        contentHeight: CGFloat,
        hasOlderMessages: Bool,
        isLoading: Bool,
        hasError: Bool,
        isFollowingLatest: Bool
    ) -> Bool {
        guard hasOlderMessages, !isLoading, !hasError, !isFollowingLatest,
              viewportHeight > 0, contentHeight > viewportHeight else { return false }
        return distanceFromTop <= viewportHeight * prefetchScreenMultiplier
    }
}

/// Top-of-transcript history paging header: stays visually invisible for the
/// first 400ms of an automatic fetch so fast loads never flash a spinner, shows
/// a calm spinner if slow, and offers a Retry fallback if paging failed.
private struct AidenEarlierMessagesHeader: View {
    @Environment(\.aidenPalette) private var palette
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    let isLoading: Bool
    let errorMessage: String?
    let onLoadEarlier: () -> Void
    @State private var showsDelayedSpinner = false

    var body: some View {
        Group {
            if errorMessage != nil {
                Group {
                    if dynamicTypeSize.isAccessibilitySize {
                        VStack(spacing: AidenSpacing.s) {
                            errorLabel
                            retryButton
                        }
                    } else {
                        HStack(spacing: AidenSpacing.s) {
                            errorLabel
                            retryButton
                        }
                    }
                }
                .frame(maxWidth: .infinity, minHeight: AidenSettingsTokens.minimumHitSize)
                .transition(.opacity)
            } else if isLoading {
                Group {
                    if showsDelayedSpinner {
                        HStack(spacing: 6) {
                            ProgressView()
                                .controlSize(.small)
                            Text("Loading earlier messages")
                                .font(.footnote.weight(.medium))
                                .foregroundStyle(palette.secondary)
                                .multilineTextAlignment(.center)
                                .fixedSize(horizontal: false, vertical: true)
                        }
                        .accessibilityElement(children: .combine)
                        .accessibilityIdentifier("aiden.history.loading")
                    } else {
                        Color.clear
                    }
                }
                .frame(maxWidth: .infinity, minHeight: AidenSettingsTokens.minimumHitSize)
                .transition(.opacity)
            } else {
                Button(action: onLoadEarlier) {
                    HStack(spacing: 6) {
                        Image(systemName: "arrow.up")
                            .font(.caption2.weight(.semibold))
                        Text("Load earlier messages")
                            .font(.footnote.weight(.medium))
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    .foregroundStyle(palette.secondary)
                    .padding(.horizontal, 14)
                    .frame(minHeight: 32)
                    .background(palette.raised, in: Capsule())
                    .frame(minWidth: AidenSettingsTokens.minimumHitSize, minHeight: AidenSettingsTokens.minimumHitSize)
                    .contentShape(.rect)
                }
                .buttonStyle(.plain)
                .frame(maxWidth: .infinity)
                .accessibilityHint("Shows older messages in this conversation")
            }
        }
        .aidenAnimation(.fade, value: showsDelayedSpinner)
        .aidenAnimation(.fade, value: errorMessage != nil)
        .task(id: isLoading) {
            guard isLoading else {
                showsDelayedSpinner = false
                return
            }
            showsDelayedSpinner = false
            try? await Task.sleep(for: AidenHistoryPagingPolicy.spinnerDelay)
            guard !Task.isCancelled, isLoading else { return }
            showsDelayedSpinner = true
        }
    }

    private var errorLabel: some View {
        Text("Couldn’t load earlier messages")
            .font(.footnote)
            .foregroundStyle(palette.secondary)
            .multilineTextAlignment(.center)
            .fixedSize(horizontal: false, vertical: true)
    }

    private var retryButton: some View {
        Button("Retry", action: onLoadEarlier)
            .font(.footnote.weight(.semibold))
            .buttonStyle(AidenCapsuleButtonStyle(kind: .soft, fullWidth: dynamicTypeSize.isAccessibilitySize))
            .accessibilityIdentifier("aiden.history.retry")
    }
}

/// Consolidated above-composer summary for task progress, delegated agents, and
/// background jobs so at most one calm adaptive line sits over the composer.
struct AidenDockActivitySummary: Equatable, Sendable {
    enum Destination: Equatable, Hashable, Sendable {
        case tasks
        case agents
        case backgroundJobs

        var menuTitle: String {
            switch self {
            case .tasks: String(localized: "Task progress")
            case .agents: String(localized: "Delegated agents")
            case .backgroundJobs: String(localized: "Background jobs")
            }
        }

        var systemImage: String {
            switch self {
            case .tasks: "checklist"
            case .agents: "person.2"
            case .backgroundJobs: "terminal"
            }
        }
    }

    let text: String
    let isStale: Bool
    let isActiveRunStatusLine: Bool
    let destinations: [Destination]
    let accessibilityLabel: String

    static func resolve(
        taskProgress: AidenRemoteChatTaskProgress?,
        agentRoster: AidenRemoteChatAgentRoster?,
        canReadTasks: Bool,
        canReadAgents: Bool,
        taskIsStale: Bool,
        agentIsStale: Bool,
        isRunning: Bool,
        runningBackgroundJobs: Int
    ) -> Self? {
        var segments: [String] = []
        var spoken: [String] = []
        var destinations: [Destination] = []
        var isActiveRunStatusLine = false
        var isStale = false

        let showsUnavailableTasks = canReadTasks
            && taskProgress?.isAvailable == false
            && taskProgress?.unavailableReason != .unsupported

        if canReadTasks, let statusLine = AidenRunStatusLine.text(taskProgress, isRunning: isRunning) {
            segments.append(statusLine)
            spoken.append(statusLine)
            destinations.append(.tasks)
            isActiveRunStatusLine = true
            isStale = isStale || taskIsStale
        } else if canReadTasks,
                  let taskProgress,
                  taskProgress.isAvailable,
                  AidenProgressPresentation.showsTaskChip(taskProgress) {
            let tasks = AidenProgressPresentation.visibleTasks(taskProgress)
            if let active = AidenProgressPresentation.activeTask(taskProgress) {
                let index = tasks.firstIndex(where: { $0.id == active.id }).map { $0 + 1 } ?? 1
                segments.append(String(localized: "Step \(index) of \(tasks.count) · \(active.activeForm ?? active.subject)"))
            } else {
                segments.append(String(localized: "Tasks \(AidenProgressPresentation.completedTaskCount(taskProgress))/\(tasks.count)"))
            }
            spoken.append(String(localized: "Task progress: \(AidenProgressPresentation.completedTaskCount(taskProgress)) of \(tasks.count) completed"))
            destinations.append(.tasks)
            isStale = isStale || taskIsStale
        } else if showsUnavailableTasks {
            segments.append(String(localized: "Tasks unavailable"))
            spoken.append(String(localized: "Task progress unavailable"))
            destinations.append(.tasks)
            isStale = isStale || taskIsStale
        }

        if canReadAgents,
           let agentRoster,
           AidenProgressPresentation.showsAgentChip(agentRoster) {
            let agentSegment: String
            let agentSpoken: String
            if !agentRoster.isAvailable {
                agentSegment = String(localized: "Agents unavailable")
                agentSpoken = String(localized: "Delegated-agent status unavailable")
            } else if agentRoster.agents.isEmpty, !agentRoster.previousTurns.isEmpty {
                agentSegment = String(localized: "Earlier agents")
                agentSpoken = String(localized: "Earlier delegated agents: \(agentRoster.previousTurns.count) turns available")
            } else {
                let active = AidenProgressPresentation.activeAgentCount(agentRoster)
                agentSegment = active > 0
                    ? String(localized: "Agents \(active) active")
                    : String(localized: "Agents \(agentRoster.agents.count)")
                agentSpoken = String(localized: "Delegated agents: \(active) active, \(agentRoster.agents.count) total")
            }
            segments.append(agentSegment)
            spoken.append(agentSpoken)
            destinations.append(.agents)
            isStale = isStale || agentIsStale
        }

        if runningBackgroundJobs > 0 {
            let jobText = segments.isEmpty
                ? (AidenBackgroundJobCopy.chip(running: runningBackgroundJobs) ?? "")
                : String(localized: "\(runningBackgroundJobs) background")
            segments.append(jobText)
            spoken.append(AidenBackgroundJobCopy.chipAccessibilityLabel(running: runningBackgroundJobs))
            destinations.append(.backgroundJobs)
        }

        guard !segments.isEmpty else { return nil }
        return Self(
            text: segments.joined(separator: " · "),
            isStale: isStale,
            isActiveRunStatusLine: isActiveRunStatusLine,
            destinations: destinations,
            accessibilityLabel: spoken.joined(separator: ", ")
        )
    }
}

private struct AidenDockActivitySummaryLine: View {
    @Environment(\.aidenPalette) private var palette
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    let summary: AidenDockActivitySummary?
    let taskProgress: AidenRemoteChatTaskProgress?
    let openTasks: () -> Void
    let openAgents: () -> Void
    let openBackgroundJobs: () -> Void

    private func open(_ destination: AidenDockActivitySummary.Destination) {
        switch destination {
        case .tasks: openTasks()
        case .agents: openAgents()
        case .backgroundJobs: openBackgroundJobs()
        }
    }

    var body: some View {
        Group {
            if let summary {
                Group {
                    if summary.isActiveRunStatusLine {
                        runStatusRow(summary)
                    } else if summary.destinations.count == 1, let only = summary.destinations.first {
                        Button {
                            open(only)
                        } label: {
                            statusText(summary)
                                .frame(maxWidth: .infinity, minHeight: AidenSettingsTokens.minimumHitSize, alignment: .leading)
                                .contentShape(.rect)
                        }
                        .buttonStyle(.plain)
                        .accessibilityLabel(spokenLabel(for: summary))
                    } else {
                        runStatusRow(summary)
                    }
                }
                .padding(.horizontal, AidenSpacing.xs)
                .transition(.opacity)
            }
        }
        .onChange(of: taskProgress) { previous, current in
            guard AidenProgressPresentation.transitionedToAllTasksCompleted(
                previous: previous,
                current: current
            ) else { return }
            AccessibilityNotification.Announcement(
                String(localized: "All tasks completed")
            ).post()
        }
    }

    private func spokenLabel(for summary: AidenDockActivitySummary) -> String {
        summary.isStale ? "\(summary.accessibilityLabel), Last known" : summary.accessibilityLabel
    }

    private func runStatusRow(_ summary: AidenDockActivitySummary) -> some View {
        let content = Group {
            if dynamicTypeSize.isAccessibilitySize {
                VStack(alignment: .leading, spacing: AidenSpacing.xs) {
                    statusText(summary)
                    detailsControl(summary)
                }
            } else {
                HStack(spacing: AidenSpacing.s) {
                    statusText(summary)
                    Spacer(minLength: AidenSpacing.xs)
                    detailsControl(summary)
                }
            }
        }
        return content
            .frame(maxWidth: .infinity, minHeight: AidenSettingsTokens.minimumHitSize, alignment: .leading)
            .accessibilityElement(children: .contain)
            .accessibilityIdentifier(summary.isActiveRunStatusLine ? "aiden.run.statusLine" : "aiden.dock.activitySummary")
    }

    private func statusText(_ summary: AidenDockActivitySummary) -> some View {
        Group {
            if dynamicTypeSize.isAccessibilitySize {
                VStack(alignment: .leading, spacing: AidenSpacing.xs) {
                    Text(summary.text)
                        .aidenType(.footnote)
                        .foregroundStyle(palette.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                    if summary.isStale {
                        Text("Last known")
                            .aidenType(.footnote)
                            .foregroundStyle(palette.secondary)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
            } else {
                HStack(spacing: AidenSpacing.xs) {
                    Text(summary.text)
                        .aidenType(.footnote)
                        .foregroundStyle(palette.secondary)
                        .lineLimit(1)
                        .truncationMode(.tail)
                    if summary.isStale {
                        Text("Last known")
                            .aidenType(.footnote)
                            .foregroundStyle(palette.secondary)
                            .lineLimit(1)
                    }
                }
            }
        }
        .accessibilityElement(children: .combine)
        .accessibilityLabel(spokenLabel(for: summary))
    }

    @ViewBuilder
    private func detailsControl(_ summary: AidenDockActivitySummary) -> some View {
        if summary.destinations.count == 1, let only = summary.destinations.first {
            Button {
                open(only)
            } label: {
                Text("Details")
                    .font(.footnote.weight(.semibold))
                    .foregroundStyle(palette.secondary)
                    .frame(minWidth: AidenSettingsTokens.minimumHitSize, minHeight: AidenSettingsTokens.minimumHitSize)
                    .contentShape(.rect)
            }
            .buttonStyle(.plain)
        } else {
            Menu {
                ForEach(summary.destinations, id: \.self) { destination in
                    Button {
                        open(destination)
                    } label: {
                        Label(destination.menuTitle, systemImage: destination.systemImage)
                    }
                }
            } label: {
                Text("Details")
                    .font(.footnote.weight(.semibold))
                    .foregroundStyle(palette.secondary)
                    .frame(minWidth: AidenSettingsTokens.minimumHitSize, minHeight: AidenSettingsTokens.minimumHitSize)
                    .contentShape(.rect)
            }
        }
    }
}

/// Pure arbitration policy between horizontal scroll containers (wide code
/// blocks, tables) and the navigation stack's interactive back-swipe gesture.
enum AidenBackSwipeGatePolicy {
    static let edgeBackSwipeMargin: CGFloat = 24
    static let overflowTolerance: CGFloat = 1

    /// Returns `true` when the touch inside a horizontal scroll container should
    /// defer the navigation back-swipe so horizontal scrolling wins cleanly.
    static func shouldBlockBackSwipe(
        contentOffsetX: CGFloat,
        leadingInset: CGFloat,
        contentWidth: CGFloat,
        viewportWidth: CGFloat,
        touchXInWindow: CGFloat,
        edgeMargin: CGFloat = edgeBackSwipeMargin
    ) -> Bool {
        let hasHorizontalOverflow = contentWidth > viewportWidth + overflowTolerance
        guard hasHorizontalOverflow else { return false }
        let scrolledFromLeading = contentOffsetX + leadingInset
        if scrolledFromLeading > overflowTolerance {
            return true
        }
        return touchXInWindow > edgeMargin
    }
}

/// Public UIKit back-swipe arbitrator placed in the transcript's background.
/// Uses `UIGestureRecognizerDelegate.shouldBeRequiredToFailBy` (zero private
/// APIs and never touches `interactivePopGestureRecognizer.delegate`) so
/// swiping horizontally inside wide code blocks or tables never pops the chat.
private struct AidenBackSwipeGate: UIViewRepresentable {
    func makeUIView(context: Context) -> GateHostView {
        GateHostView()
    }

    func updateUIView(_ uiView: GateHostView, context: Context) {
        uiView.attachIfNeeded()
    }

    static func dismantleUIView(_ uiView: GateHostView, coordinator: ()) {
        uiView.detach()
    }

    @MainActor
    final class GateHostView: UIView {
        private weak var attachedScrollView: UIScrollView?
        private var recognizer: GateRecognizer?

        init() {
            super.init(frame: .zero)
            isUserInteractionEnabled = false
            backgroundColor = .clear
            isAccessibilityElement = false
        }

        @available(*, unavailable)
        required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

        override func didMoveToSuperview() {
            super.didMoveToSuperview()
            attachIfNeeded()
        }

        override func didMoveToWindow() {
            super.didMoveToWindow()
            attachIfNeeded()
        }

        func attachIfNeeded() {
            guard let scrollView = enclosingScrollView() else { return }
            if attachedScrollView === scrollView, recognizer != nil { return }
            detach()
            let gate = GateRecognizer(transcriptScrollView: scrollView)
            scrollView.addGestureRecognizer(gate)
            attachedScrollView = scrollView
            recognizer = gate
        }

        func detach() {
            if let recognizer, let attachedScrollView {
                attachedScrollView.removeGestureRecognizer(recognizer)
            }
            recognizer = nil
            attachedScrollView = nil
        }

        private func enclosingScrollView() -> UIScrollView? {
            var current = superview
            while let candidate = current {
                if let scrollView = candidate as? UIScrollView { return scrollView }
                current = candidate.superview
            }
            return nil
        }
    }

    private final class GateRecognizer: UIGestureRecognizer, UIGestureRecognizerDelegate {
        private weak var transcriptScrollView: UIScrollView?
        private var blocksPop = false

        init(transcriptScrollView: UIScrollView) {
            self.transcriptScrollView = transcriptScrollView
            super.init(target: nil, action: nil)
            cancelsTouchesInView = false
            delaysTouchesBegan = false
            delaysTouchesEnded = false
            delegate = self
        }

        override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent) {
            super.touchesBegan(touches, with: event)
            guard let touch = touches.first,
                  let transcript = transcriptScrollView,
                  let horizontal = enclosingHorizontalScrollView(for: touch.view, stoppingAt: transcript)
            else {
                state = .failed
                return
            }
            let windowX = touch.location(in: nil).x
            blocksPop = AidenBackSwipeGatePolicy.shouldBlockBackSwipe(
                contentOffsetX: horizontal.contentOffset.x,
                leadingInset: horizontal.adjustedContentInset.left,
                contentWidth: horizontal.contentSize.width,
                viewportWidth: horizontal.bounds.width,
                touchXInWindow: windowX
            )
            if !blocksPop {
                state = .failed
                return
            }
            state = .began
        }

        override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent) {
            super.touchesMoved(touches, with: event)
            guard blocksPop else {
                state = .failed
                return
            }
            state = .changed
        }

        override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent) {
            super.touchesEnded(touches, with: event)
            state = blocksPop ? .ended : .failed
        }

        override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent) {
            super.touchesCancelled(touches, with: event)
            state = .cancelled
        }

        override func reset() {
            super.reset()
            blocksPop = false
        }

        private func enclosingHorizontalScrollView(
            for startView: UIView?,
            stoppingAt transcript: UIScrollView
        ) -> UIScrollView? {
            var current = startView
            while let candidate = current, candidate !== transcript {
                if let scrollView = candidate as? UIScrollView,
                   scrollView.contentSize.width > scrollView.bounds.width + AidenBackSwipeGatePolicy.overflowTolerance {
                    return scrollView
                }
                current = candidate.superview
            }
            return nil
        }

        private func navigationController() -> UINavigationController? {
            var responder: UIResponder? = view
            while let next = responder {
                if let controller = next as? UIViewController {
                    return controller.navigationController
                }
                responder = next.next
            }
            return nil
        }

        func gestureRecognizer(
            _ gestureRecognizer: UIGestureRecognizer,
            shouldRecognizeSimultaneouslyWith otherGestureRecognizer: UIGestureRecognizer
        ) -> Bool {
            !isNavigationPopGesture(otherGestureRecognizer)
        }

        func gestureRecognizer(
            _ gestureRecognizer: UIGestureRecognizer,
            shouldBeRequiredToFailBy otherGestureRecognizer: UIGestureRecognizer
        ) -> Bool {
            isNavigationPopGesture(otherGestureRecognizer)
        }

        private func isNavigationPopGesture(_ other: UIGestureRecognizer) -> Bool {
            guard let nav = navigationController() else { return false }
            if other === nav.interactivePopGestureRecognizer { return true }
            return other is UIPanGestureRecognizer && other.view === nav.view
        }
    }
}

private struct AidenChatJumpToLatestGlassModifier: ViewModifier {
    @Environment(\.aidenPalette) private var palette
    let reduceTransparency: Bool

    /// It floats over the transcript, white user bubbles included, so it
    /// carries the raised fill under its glass and a soft lift: clear glass
    /// over a white bubble left a bare arrow on top of the bubble's text.
    @ViewBuilder
    func body(content: Content) -> some View {
        Group {
            if reduceTransparency {
                content
                    .background(palette.raised, in: Circle())
                    .overlay(Circle().stroke(palette.foreground.opacity(0.14), lineWidth: 0.5))
            } else {
                content.glassEffect(.regular.tint(palette.raised.opacity(0.85)).interactive(), in: Circle())
            }
        }
        .shadow(color: palette.foreground.opacity(0.16), radius: 8, y: 3)
    }
}

/// Revision 64: choose another workspace to continue a chat whose folder is
/// gone. Rows name the workspace, its permission and branch, never a path.
struct AidenContinueInNewChatSheet: View {
    let workspaces: [AidenWorkspace]
    let isContinuing: Bool
    let errorMessage: String?
    let onCancel: () -> Void
    let onChoose: (String) -> Void

    var body: some View {
        NavigationStack {
            List {
                Section {
                    ForEach(workspaces) { workspace in
                        Button {
                            onChoose(workspace.id)
                        } label: {
                            AidenWorkspaceRow(workspace: workspace)
                                .frame(maxWidth: .infinity, alignment: .leading)
                                .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                        .disabled(isContinuing)
                    }
                } header: {
                    Text("Workspaces")
                } footer: {
                    Text("Aiden copies this whole chat into a new chat in the workspace you choose. This chat stays as it is.")
                }
                if let errorMessage {
                    Section {
                        Label {
                            Text(errorMessage)
                                .foregroundStyle(.primary)
                        } icon: {
                            Image(systemName: "exclamationmark.triangle.fill")
                                .foregroundStyle(.orange)
                        }
                        .accessibilityElement(children: .combine)
                    }
                }
            }
            .navigationTitle("Continue in a New Chat")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel", action: onCancel)
                }
                if isContinuing {
                    ToolbarItem(placement: .confirmationAction) {
                        ProgressView()
                            .accessibilityLabel("Continuing in a new chat")
                    }
                }
            }
        }
        .presentationDetents([.medium, .large])
        .presentationDragIndicator(.visible)
        .interactiveDismissDisabled(isContinuing)
    }
}
