import Photos
import SwiftUI
import UniformTypeIdentifiers

/// What a durable Bot chat keeps across a rebuild of its views, as a
/// workspace chat's screen does (`AidenChatScreenParts`): the composer with
/// its draft, attachments and voice, the attachment picker, the reader's
/// place, and the conversation with its feed. The feed runs here rather than
/// in a view's task, so opening or closing an iPhone Duo, which builds the
/// views again, doesn't end it.
@MainActor
final class AidenBotSessionScreenParts: AidenTranscriptPlace {
    let composerSession: AidenComposerSession
    let follow = AidenTranscriptFollowController()
    let attachmentPicker = AidenAttachmentPickerState()
    let sendArrivalTracker = AidenSendArrivalTracker()
    /// The conversation whose feed is running, while one is.
    private(set) var model: AidenBotSessionModel?
    /// Explicit start and feed lifecycle (`bots-chat-start-and-feed`).
    private(set) var lifecycle = AidenBotSessionFeedLifecycleMachine()
    /// The grants its feed opened with (`aidenBotSessionFeedGrants`).
    var feedOpenedWith: Set<AidenRemoteCapability> { lifecycle.grants }
    private var feedSlot = AidenTaskSlot<AidenBotSessionFeedLifecycleMachine.Token>()

    init(composerSession: AidenComposerSession? = nil) {
        self.composerSession = composerSession ?? AidenComposerSession()
        super.init()
    }

    /// The conversation a feed is still running for `key`, which a rebuilt
    /// view takes over instead of starting another. Once the feed has ended
    /// (its machine was forgotten, or it was stopped) there is none, and the
    /// next start opens a new conversation.
    func runningModel(for key: String) -> AidenBotSessionModel? {
        guard lifecycle.isRunning(for: key), feedSlot.token != nil else { return nil }
        return model
    }

    /// Opens `model`'s feed, in place of any feed running: its first
    /// snapshot and its stream, with the outbox it sends. Returns the feed,
    /// for tests.
    @discardableResult
    func run(
        _ model: AidenBotSessionModel,
        for key: String,
        grants: Set<AidenRemoteCapability> = []
    ) -> Task<Void, Never> {
        let effects = lifecycle.handle(.startFeed(key: key, grants: grants))
        var createdTask: Task<Void, Never>?
        for effect in effects {
            switch effect {
            case .cancelFeed:
                feedSlot.cancel()
            case .clearModel:
                self.model = nil
            case .reopenFeed:
                break
            case .openFeed(let token):
                self.model = model
                createdTask = feedSlot.start(token) { [weak self] in
                    // Hydrate local disk cache, draft, and outbox first, then let the
                    // SSE stream's opening snapshot reconcile state once (avoiding a
                    // duplicate concurrent `GET /bots/{id}/session` full snapshot).
                    await model.hydrateLocalState()
                    await model.listen()
                    // Leaving stops the sending at once.
                    model.release()
                    // The listener also returns by itself once its machine's pairing
                    // is gone: a released model is no longer a running conversation.
                    self?.ended(token)
                }
            }
        }
        return createdTask ?? Task {}
    }

    func updateGrants(_ grants: Set<AidenRemoteCapability>) {
        for effect in lifecycle.handle(.grantsChanged(grants)) {
            if case .reopenFeed(let updated) = effect, let model {
                model.allowedSupported = updated.contains(.botAllowed)
                model.plansSupported = updated.contains(.botPlans)
                model.reopenFeed()
            }
        }
    }

    private func ended(_ token: AidenBotSessionFeedLifecycleMachine.Token) {
        for effect in lifecycle.handle(.feedEnded(token: token)) {
            if case .clearModel = effect {
                feedSlot.finish(token)
                model = nil
            }
        }
    }

    /// Ends the feed: the screen is hidden, or another start replaces it.
    func stop() {
        for effect in lifecycle.handle(.stop) {
            switch effect {
            case .cancelFeed:
                feedSlot.cancel()
            case .clearModel:
                model = nil
            case .openFeed, .reopenFeed:
                break
            }
        }
    }
}

/// The Bot chat on a host that advertises `bot-durable-session-v1`: one
/// durable conversation per Bot, loaded from `GET /bots/{id}/session` and kept
/// live by its event stream.
struct AidenBotSessionChatView: View {
    @Bindable var coordinator: AidenRemoteCoordinator
    let botID: String
    var initialSummary: AidenBotSummary?

    @Environment(\.dismiss) private var dismiss
    @Environment(\.aidenConversationMachine) private var conversationMachine
    @State private var isChatVisible = false
    @Environment(\.aidenPalette) private var palette
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.scenePhase) private var scenePhase
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?
    @State private var sceneRefreshGate = AidenSceneRefreshGate(refreshOnFirstActivation: false)
    @State private var model: AidenBotSessionModel?
    @State private var summary: AidenBotSummary?
    /// The Bot's own stored wording; revision 61 phones read Show tool activity instead.
    @State private var storedWording: AidenBotChatActivityWording?
    @AppStorage(AidenToolActivityPreference.defaultsKey) private var showToolActivity = false
    /// Lives here, not in the composer: the composer leaves while the Bot needs a model.
    @State private var composerSession: AidenComposerSession
    /// Exclusive push route over the Bot chat (`bots-chat-route`).
    @State private var pushRoute: AidenBotChatPushRoute?
    /// Exclusive modal sheet + session-sheet handoff (`bots-chat-route`).
    @State private var sheetMachine = AidenBotChatSheetMachine<AidenBotConversationFileGrant>()
    /// What the header avatar shows, spoken by the title capsule.
    @State private var settledAvatar: AidenBotAvatarState = .idle
    /// The profile's Voice button: dictation starts once the chat is back.
    @State private var startsVoiceOnReturn = false
    @State private var isConfirmingDelete = false
    /// A settings Save that didn't reach the Mac after its page closed (R15).
    @State private var settingsSaveError: String?
    /// Dedicated local alert state for file-import errors so they never misroute
    /// as a pre-load connection banner or vanish when the first snapshot arrives.
    @State private var fileImportError: String?
    /// The Bot's conversation tools, loaded once it has a conversation; Files
    /// is offered only when they grant file access.
    @State private var filesTools: AidenBotChatToolsModel?
    /// Steer or Queue while the Bot works; back to Queue when the turn ends.
    @State private var busyMode = aidenBotBusyMode(nil, isRunning: false)
    /// Bumped by Try again after the chat couldn't start, to start it again.
    @State private var startAttempt = 0
    /// The chat couldn't start (no pairing or credential to reach the Mac with).
    @State private var startFailed = false
    /// Content growth must not be mistaken for the reader scrolling away.
    @State private var follow: AidenTranscriptFollowController
    /// Bumped by the person's own send: the transcript scrolls to it wherever it was.
    @State private var ownSendScroll = 0
    /// Keeps non-animated follow ticks from cancelling an in-flight animated send glide.
    @State private var isSendScrollInFlight = false
    @State private var sendScrollReleaseTask: Task<Void, Never>?
    @State private var spending = AidenSpendingNoticeModel()
    @Environment(\.aidenReduceMotion) private var reduceMotion
    /// The workspace chat's + picker (Files, Camera, Photos), reused as is (revision 33).
    @State private var attachmentPicker: AidenAttachmentPickerState
    /// Tracks newly sent user bubbles and images for composer-edge arrival motion.
    @State private var sendArrivalTracker: AidenSendArrivalTracker
    /// The one settled message whose timestamp footer a tap has shown.
    @State private var footerReveal = AidenMessageFooterReveal()
    /// Native selectable text sheet ("Select Text") with "Ask About This".
    @State private var selectTextRequest: AidenSelectTextRequest?
    /// Recently copied assistant reply ID for zero-height-shift checkmark feedback.
    @State private var copiedMessageID: String?
    @State private var copyFeedbackTask: Task<Void, Never>?
    /// Full-screen media preview for staged pending image attachments.
    @State private var pendingAttachmentPreview: AidenAttachmentGallerySelection?
    /// Quiet 2-second grace before surfacing a transient reconnect dock pill.
    @State private var reconnectGrace = AidenReconnectGracePolicy()
    @State private var reconnectGraceTick = 0

    /// The shell's hold on this chat's screen, when it keeps one.
    private let screen: AidenChatScreen?
    /// Everything that outlives these views, and the reader's place.
    @State private var parts: AidenBotSessionScreenParts
    /// This screen's rows, as against those of the screen a fold replaces.
    @State private var rowFrameScreen = UUID()

    /// `screen` and `parts` are the shell's, when it keeps this chat's
    /// screen across a rebuild of its views.
    init(
        coordinator: AidenRemoteCoordinator,
        botID: String,
        initialSummary: AidenBotSummary? = nil,
        composerSession: AidenComposerSession? = nil,
        machine: String,
        screen: AidenChatScreen? = nil,
        parts: AidenBotSessionScreenParts? = nil
    ) {
        self.coordinator = coordinator
        self.botID = botID
        self.initialSummary = initialSummary
        self.screen = screen
        let parts = parts ?? AidenBotSessionScreenParts(composerSession: composerSession)
        _parts = State(initialValue: parts)
        _composerSession = State(initialValue: parts.composerSession)
        _follow = State(initialValue: parts.follow)
        _attachmentPicker = State(initialValue: parts.attachmentPicker)
        _sendArrivalTracker = State(initialValue: parts.sendArrivalTracker)
        // A Bot chat stays on the machine it opened on, whatever the default does.
        _openedOn = State(initialValue: machine)
    }

    /// Only while the chat itself is in front: any sheet over it, the session
    /// sheet included, ends the foreground visit.
    private var resumeVisitIsActive: Bool {
        isChatVisible && scenePhase == .active && pushRoute == nil && !sheetMachine.hasActiveModal
            && !attachmentPicker.isPresented && selectTextRequest == nil && pendingAttachmentPreview == nil
    }

    private var bot: AidenBotSummary? { summary ?? initialSummary }

    /// The machine the chat opened on, so moving the default leaves it there.
    @State private var openedOn: String
    private var machineID: String { openedOn }
    /// This screen while it shows `openedOn`'s chat. A machine that revokes this
    /// phone keeps its data until the screen goes, as a chat's does, so the
    /// draft isn't purged from under the person.
    @State private var onScreen = AidenBotChatOnScreen()

    /// The machine this chat belongs to.
    /// The status line's wording: the Bot's own, or this phone's Show tool
    /// activity switch on a Mac with the revision 61 cards.
    private func applyWording() {
        model?.wording = AidenToolActivityPreference.wording(
            botWording: storedWording,
            hostOffersBotUX: ownerConnection?.installation.offersBotUX == true,
            showToolActivity: showToolActivity
        )
    }

    private var ownerConnection: AidenHostConnection? {
        coordinator.hosts.connection(for: model?.owner.instanceId ?? machineID)
    }

    private func isAdvertised(_ feature: String) -> Bool {
        AidenBotHostFeature.isAdvertised(feature, by: coordinator.knownServerFeatures(of: machineID))
    }

    private var activitySupported: Bool {
        aidenBotActivitySupported(server: ownerConnection?.server, installation: ownerConnection?.installation)
    }

    /// Profile, Advanced, Files and Delete, all on the chat's own machine.
    var tools: AidenBotSessionTools {
        AidenBotSessionTools(coordinator: coordinator, machine: openedOn, botID: botID)
    }

    private func machineContext() throws -> AidenRemoteRequestContext {
        try coordinator.ownerContext(for: openedOn)
    }

    private var canWrite: Bool {
        ownerConnection?.connectionState == .connected && canCompose
    }

    /// Whether the chat's own machine keeps spending limits.
    private var supportsSpending: Bool {
        ownerConnection?.server?.supportsSpendingLimits == true
    }

    private var spendingTransport: AidenSpendingTransport? {
        guard supportsSpending else { return nil }
        guard let context = try? coordinator.ownerContext(for: model?.owner.instanceId ?? machineID) else { return nil }
        return try? coordinator.remoteClient(for: context)
    }

    private var spendingRefreshKey: String {
        [
            machineID,
            String(supportsSpending),
            String(model?.isRunning == true),
            String(model?.entries.count ?? 0),
            model?.errorMessage ?? "",
        ].joined(separator: "|")
    }

    private var canCompose: Bool { AidenBotSessionModel.canCompose(on: ownerConnection) }

    /// Whether the mic in this chat's composer would start now.
    private var canStartVoice: Bool {
        guard let model, !composerSession.isVoiceBusy else { return false }
        let controls = model.composerControls(connection: ownerConnection, hasContent: composerSession.hasContent)
        return controls.offersMic && controls.micIsEnabled
    }

    /// Answering a Bot's tool approval needs `approval:respond` beside Bot write.
    private var canRespondToApprovals: Bool {
        canWrite && ownerConnection?.installation.hasNegotiatedAccess(to: .approvalRespond) == true
    }

    /// Answering a routine proposal needs Bot write and `bot-proactive-v1`.
    private var canRespondToProposals: Bool {
        canWrite && isAdvertised(AidenBotHostFeature.proactive)
    }

    private var canRequestConnections: Bool {
        canWrite && isAdvertised(AidenBotHostFeature.connectionRequests)
    }

    // The body is split in three so the type checker takes each part on
    // its own: the screen and its lifecycle, what it presents, and what
    // it watches.
    var body: some View {
        presenting(chatScreen)
        .alert("Resume with an unconfirmed cost?", isPresented: Binding(
            get: { model?.resumeModel?.needsConsent == true },
            set: { _ in }
        )) {
            Button("Resume and acknowledge possible charge") { Task { await model?.confirmUnknownCostResume() } }
            Button("Cancel", role: .cancel) { model?.resumeModel?.cancelConsent() }
        } message: { Text(AidenBotResumeModel.confirmation) }
        .alert(
            "Something Went Wrong",
            isPresented: Binding(
                get: { alertMessage != nil },
                set: { if !$0 { clearErrors() } }
            )
        ) {
            Button("OK", role: .cancel) { clearErrors() }
        } message: {
            Text(alertMessage ?? "Please try again.")
        }
        .task(id: effectiveBannerConnectionState) {
            let state = effectiveBannerConnectionState
            reconnectGrace.update(for: state)
            guard let remaining = reconnectGrace.remainingGrace(for: state) else {
                if state == .connecting { reconnectGraceTick &+= 1 }
                return
            }
            try? await Task.sleep(for: .seconds(remaining))
            guard !Task.isCancelled else { return }
            reconnectGraceTick &+= 1
        }
        .task(id: "\(machineID)|\(startAttempt)") {
            await start()
        }
        .task(id: filesLookupKey) {
            await loadFilesTools()
        }
        // Revision 47: re-read the Bot's month after each reply, send and refusal.
        .task(id: spendingRefreshKey) {
            await spending.refresh(owner: .bot(botID), transport: spendingTransport)
        }
        .onChange(of: model?.isRunning == true) { _, running in
            busyMode = aidenBotBusyMode(busyMode, isRunning: running)
        }
        .onChange(of: dockContent.keepsComposer) { _, keepsComposer in
            guard !keepsComposer else { return }
            composerSession.putAwayKeyboard()
            attachmentPicker.dismiss()
        }
        // The last-known capabilities stand in until the Mac answers (R21).
        .onChange(of: activitySupported) { _, supported in
            model?.activitySupported = supported
        }
        .onChange(of: isAdvertised(AidenBotHostFeature.attachments)) { _, supported in
            model?.attachmentsSupported = supported
            if !supported { attachmentPicker.dismiss() }
        }
        // The Mac shapes the feed by the grants this phone holds when it opens
        // (cards, Chat activity, hand-offs and the paused state). The chat can
        // open from the saved features while the phone connects, before this
        // connection negotiated a grant (`bot:handoffs` after the Mac updates);
        // once it is negotiated, a feed that opened without it opens again.
        .onChange(of: showToolActivity) { _, _ in applyWording() }
        .onChange(of: aidenBotSessionFeedGrants(ownerConnection?.installation)) { _, grants in
            parts.updateGrants(grants)
        }
        // A first load that failed is a quiet hint while the chat keeps
        // reconnecting; once a snapshot arrives it is no longer news.
        .onChange(of: model?.hasLoaded == true) { _, loaded in
            if loaded { model?.errorMessage = nil }
        }
    }

    private var chatScreen: some View {
        // The title capsule names the machine on its status line.
        AidenTranscriptScaffold(dock: dock, showsMachineSubtitle: false) { transcript }
            // The name capsule hangs just under the avatar in the bar.
            .safeAreaBar(edge: .top, spacing: 0) { AidenChatStackedTitle(capsule: header) }
            .aidenAttachmentOverlay(
                picker: attachmentPicker,
                session: composerSession,
                coordinateSpaceName: AidenBotComposerCoordinateSpace.name,
                attachmentCapacity: model?.attachmentsSupported == true ? (model?.attachmentCapacity ?? 0) : 0,
                canChoosePhotos: model?.attachmentsSupported == true,
                isBotChat: false,
                isBusy: (model?.isPreparingAttachments ?? true) || !canWrite,
                allowedContentTypes: [.image, .plainText, .sourceCode, .json, .xml, .commaSeparatedText],
                onCaptureCameraPhoto: { data in
                    if let model { attachCapturedPhoto(data, model: model) }
                },
                onCommitPhotos: {
                    if let model { attachSelectedPhotos(model) }
                },
                onPickQuickPhoto: { selection in
                    if let model { attachQuickPhoto(selection, model: model) }
                },
                onImportFiles: { urls in
                    attachImportedFiles(urls)
                },
                onFileImportError: { _ in
                    fileImportError = String(localized: "One selected attachment could not be added. Other attachments are still ready to send.")
                }
            )
        .preference(key: AidenChatHoldsAttachmentsKey.self, value: composerSession.holdsAttachments)
        .onChange(of: scenePhase) { _, phase in
            if AidenVoiceCaptureLifecyclePolicy.shouldDiscardRecording(for: phase) {
                composerSession.stopVoice()
            }
        }
        .onReceive(NotificationCenter.default.publisher(for: .aidenStopDictationForReadAloud)) { _ in
            composerSession.stopVoice()
        }
        .onAppear {
            screen?.appeared()
            parts.screenAppeared(rowFrameScreen)
            coordinator.setOnScreen(true, view: onScreen, instanceId: openedOn)
            isChatVisible = true
            model?.setHapticsActive(true)
            model?.setResumeForegroundVisit(active: resumeVisitIsActive)
        }
        .onDisappear {
            isChatVisible = false
            copyFeedbackTask?.cancel()
            copyFeedbackTask = nil
            clearSendScrollInFlight()
            coordinator.setOnScreen(false, view: onScreen, instanceId: openedOn)
            let hidden = { [parts, attachmentPicker, composerSession] in
                parts.model?.setHapticsActive(false)
                parts.model?.setResumeForegroundVisit(active: false)
                parts.stop()
                parts.sendArrivalTracker.reset()
                attachmentPicker.reset()
                composerSession.stopVoice()
                composerSession.discardAttachments()
            }
            // A screen the shell keeps knows whether this is its containers
            // being swapped or the reader leaving (`AidenChatScreen`). A swap
            // keeps the feed, the draft, the attachments and a recording.
            if let screen {
                screen.disappeared(hidden: hidden, left: {})
            } else {
                hidden()
            }
        }
        .onChange(of: resumeVisitIsActive) { _, active in
            // The feed remains alive for background hand-offs (G24).
            model?.setResumeForegroundVisit(active: active)
        }
        .onChange(of: scenePhase) { _, phase in
            if sceneRefreshGate.transition(to: phase) == .refresh {
                // Wake any iOS-suspended SSE socket or backoff sleep immediately
                // on foreground return with a short grace window before showing
                // the reconnecting banner.
                model?.wakeForForeground()
            }
        }
    }

    private func presenting(_ content: some View) -> some View {
        content
        .background {
            ZStack(alignment: .top) {
                palette.canvas.ignoresSafeArea()
                if let bot {
                    AidenBotTint.wash(bot.avatar.semantic.recipe.color, palette: palette, isDark: colorScheme == .dark)
                        .mask {
                            LinearGradient(
                                colors: [.black, .black.opacity(0)],
                                startPoint: .top,
                                endPoint: .bottom
                            )
                        }
                        .frame(height: 180)
                        .ignoresSafeArea(edges: .top)
                        .allowsHitTesting(false)
                        .accessibilityHidden(true)
                }
            }
        }
        .environment(\.openURL, OpenURLAction { url in
            AidenLinkOpener.handleOpenURL(url)
        })
        // The header takes the title's place in a bar along the top. A side
        // rail can't hold it, so the title says whose chat this is there.
        .navigationTitle(bot?.name ?? String(localized: "Bot"))
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .principal) { avatarHeader }
            ToolbarItem(placement: .topBarTrailing) { moreMenu }
        }
        .aidenPrefersToolbarItems()
        .aidenBotDeleteConfirmation(
            isPresented: $isConfirmingDelete,
            botName: bot?.name ?? "this Bot",
            onConfirm: deleteBot
        )
        .sheet(item: $selectTextRequest) { request in
            AidenSelectTextSheet(
                text: request.text,
                onAskAbout: canQuoteIntoComposer ? quoteIntoComposer : nil
            )
        }
        .fullScreenCover(item: $pendingAttachmentPreview) { selection in
            let imageAttachments = pendingImageMessageAttachments
            AidenAttachmentGalleryView(
                attachments: imageAttachments,
                initialAttachmentID: selection.id,
                loadData: { attachment in
                    model?.attachmentImageData(attachment.id)
                }
            )
        }
        .sheet(isPresented: Binding(
            get: { sheetMachine.filesGrant != nil },
            set: { if !$0 { _ = sheetMachine.handle(.dismissModal) } }
        )) {
            if let grant = sheetMachine.filesGrant {
                NavigationStack {
                    AidenBotConversationFilesView(coordinator: coordinator, grant: grant)
                        .toolbar {
                            ToolbarItem(placement: .cancellationAction) {
                                Button("Done") { _ = sheetMachine.handle(.dismissModal) }
                                    .aidenBotBarButton()
                            }
                        }
                }
            }
        }
        .sheet(
            isPresented: Binding(
                get: { sheetMachine.isShowingSession },
                set: { isPresented in
                    if isPresented {
                        _ = sheetMachine.handle(.openSession)
                    } else if sheetMachine.isShowingSession {
                        _ = sheetMachine.handle(.dismissModal)
                    }
                }
            ),
            onDismiss: runPendingSessionAction
        ) {
            AidenSessionSheet(
                config: sessionSheetConfig,
                actions: AidenSessionActions { _ = sheetMachine.handle(.chooseSessionAction($0)) }
            )
        }
        .sheet(isPresented: Binding(
            get: { sheetMachine.peerExchangeID != nil },
            set: { if !$0 { _ = sheetMachine.handle(.dismissModal) } }
        )) {
            if let peerExchangeID = sheetMachine.peerExchangeID {
                NavigationStack {
                    AidenBotPeerExchangeView(coordinator: coordinator, machine: openedOn, botID: botID, exchangeID: peerExchangeID)
                        .toolbar { ToolbarItem(placement: .confirmationAction) { Button("Done") { _ = sheetMachine.handle(.dismissModal) } } }
                }
            }
        }
        // Exclusive push destinations over the Bot chat: Profile (optionally opening Memory/Edit) or Settings.
        .navigationDestination(item: $pushRoute) { route in
            switch route {
            case .profile(let opensFirst):
                if let bot {
                    tools.profile(
                        // The chat may have seen the Bot work since the Bot list said.
                        bot.lastActive(atLeast: AidenBotProfileGlance.lastActivity(in: model?.entries ?? [])),
                        opensFirst: opensFirst,
                        onChanged: { Task { await loadSummary() } },
                        onDeleted: {
                            pushRoute = nil
                            dismiss()
                        },
                        onChat: { pushRoute = nil },
                        onVoice: canStartVoice ? {
                            startsVoiceOnReturn = true
                            pushRoute = nil
                        } : nil
                    )
                }
            case .settings(let page):
                // "Set up" and "Can use" land here; a saved model or access
                // change refreshes the session state.
                tools.settings(
                    page,
                    onSaved: { updated in
                        summary = AidenBotSummary(detail: updated, listed: bot)
                        storedWording = updated.chatActivity?.wording
                        applyWording()
                        Task { await model?.load() }
                    },
                    onSaveFailed: { settingsSaveError = $0 }
                )
            }
        }
        .onChange(of: pushRoute) { oldRoute, newRoute in
            guard case .profile = oldRoute, newRoute == nil else { return }
            guard startsVoiceOnReturn else { return }
            startsVoiceOnReturn = false
            guard canStartVoice, !composerSession.isRecording else { return }
            Task { await composerSession.toggleVoice() }
        }
    }

    /// A failed settings save, then unsent messages that couldn't be restored
    /// (shown even before the first snapshot), then the chat's own error once
    /// loaded. A refused delete is the app-wide alert's: the chat has closed.
    private var alertMessage: String? {
        fileImportError ?? settingsSaveError ?? model?.restoreNotice ?? (model?.hasLoaded == true ? model?.errorMessage : nil)
    }

    private func clearErrors() {
        fileImportError = nil
        settingsSaveError = nil
        model?.restoreNotice = nil
        // Before the first snapshot the chat's error is the connection hint, not this alert.
        if model?.hasLoaded == true { model?.errorMessage = nil }
    }

    private var filesGrant: AidenBotConversationFileGrant? {
        filesTools?.reachableFileGrant(coordinator: coordinator, hostAllowsMutations: canWrite)
    }

    /// Looked up again once the chat has entries, since a brand-new Bot has
    /// no conversation until its first message.
    private var filesLookupKey: String {
        "\(machineID)|\(model?.entries.isEmpty == false)"
    }

    /// Profile, Files, Memory, Edit and Delete for this Bot.
    private var moreMenu: some View {
        Button {
            _ = sheetMachine.handle(.openSession)
        } label: {
            // A title as well as the symbol, for the side rail's overflow.
            Label("More", systemImage: AidenChromeSymbols.overflowMenu)
        }
        .disabled(bot == nil)
        .accessibilityLabel("More for \(bot?.name ?? "this Bot")")
    }

    private var sessionSheetConfig: AidenSessionSheetConfig {
        .bot(
            title: bot?.name ?? "Bot",
            hasFiles: filesGrant != nil,
            hasMemory: isAdvertised(AidenBotHostFeature.memory),
            canDelete: tools.canDelete,
            isDeleting: false
        )
    }

    private func runPendingSessionAction() {
        for effect in sheetMachine.handle(.sessionDismissed) {
            guard case .runSessionAction(let action) = effect else { continue }
            switch action {
            case .profile:
                pushRoute = .profile(opens: nil)
            case .files:
                if let grant = filesGrant {
                    _ = sheetMachine.handle(.openFiles(grant))
                }
            case .memory:
                pushRoute = .profile(opens: .memory)
            case .edit:
                pushRoute = .profile(opens: .edit)
            case .delete:
                isConfirmingDelete = true
            case .rename, .fork, .readAloud:
                // A durable Bot's chat has no rename, forks or read aloud today.
                break
            }
        }
    }

    /// Deletes at once (R15): the chat closes and the Bot leaves the list
    /// while the delete goes to its Mac. A refusal brings the Bot back and
    /// the app-wide alert says so.
    private func deleteBot() {
        let name = bot?.name ?? "This Bot"
        let tools = tools
        coordinator.deleteBotInBackground(
            botID: botID,
            name: name,
            machine: openedOn,
            operation: { try await tools.delete() }
        )
        dismiss()
    }

    @MainActor
    private func loadFilesTools() async {
        // These tools read and write the chat's own machine.
        guard let context = try? machineContext(),
              let client = try? coordinator.remoteClient(for: context),
              let query = try? AidenBotConversationQuery(botId: botID),
              let page = try? await client.botConversations(query: query),
              coordinator.holds(context),
              let chatID = aidenBotSessionConversationChatID(botID: botID, conversations: page.conversations),
              filesTools?.chatID != chatID || filesGrant == nil else {
            return
        }
        let files = tools.filesTools(chatID: chatID)
        await files.load(coordinator: coordinator)
        guard coordinator.holds(context) else { return }
        filesTools = files
    }

    /// The chat header: the Bot's name over what it is doing on a glass
    /// capsule. Tapping it opens the Bot's profile.
    private var header: AidenChatTitleCapsule {
        AidenChatTitleCapsule(
            title: bot?.name ?? String(localized: "Bot"),
            status: bot == nil ? nil : titleStatus,
            accessibilityHint: "Opens the Bot’s profile",
            settledAvatar: bot == nil ? nil : settledAvatar
        ) {
            // Nothing to open until the Bot has loaded.
            if bot != nil { pushRoute = .profile(opens: nil) }
        }
    }

    /// The status line's word while the Bot works, why it can't answer when it
    /// can't, and otherwise what it is for.
    private var titleStatus: AidenChatTitleStatus {
        if let model {
            return model.titleStatus(
                nowMs: Int(Date().timeIntervalSince1970 * 1_000), purpose: bot?.purpose, machine: conversationMachine
            )
        }
        // Before the session loads, the summary's state stands in.
        return .bot(
            state: bot?.paused == true ? .paused : bot?.sessionState,
            statusWord: nil,
            waitsForYou: false,
            purpose: bot?.purpose,
            machine: conversationMachine
        )
    }

    /// The header avatar's signal. Before the model loads, nothing has run, so
    /// a missing model reads as a quiet stop rather than a turn that finished.
    private var avatarSignal: AidenBotAvatarSignal {
        model.map { AidenBotAvatarSignal(model: $0) } ?? AidenBotAvatarSignal(stopped: true)
    }

    /// The Bot's face in the middle of the bar, over its name; like the name,
    /// it opens the profile. It plays what the turn is doing, while the
    /// capsule's status line says the same in words for VoiceOver.
    private var avatarHeader: some View {
        AidenChatHeaderAvatar {
            if bot != nil { pushRoute = .profile(opens: nil) }
        } avatar: {
            if let bot {
                AidenBotSettledAvatarState(signal: avatarSignal, onShownChange: { settledAvatar = $0 }) { state in
                    AidenBotCanonicalAvatarView(
                        coordinator: coordinator,
                        machine: openedOn,
                        botID: bot.id,
                        avatar: bot.avatar,
                        name: bot.name,
                        size: AidenChatHeaderAvatar<EmptyView>.size,
                        // A resting header draws the still sprite, with no animation clock.
                        state: state == .idle ? nil : state
                    )
                }
            } else {
                Circle().fill(palette.raised)
            }
        }
        .disabled(bot == nil)
        .accessibilityIdentifier("chat-avatar")
    }

    /// Under the bar's face and name: where the Bot runs, what it keeps, and
    /// when the conversation began. Nothing when none of that is known.
    @ViewBuilder
    private func introHeader(model: AidenBotSessionModel) -> some View {
        let subtitle = AidenBotIntroCopy.subtitle(
            machine: coordinator.machineName(of: openedOn),
            remembers: isAdvertised(AidenBotHostFeature.memory)
        )
        let startedAt = model.conversationStartedAt
        if subtitle != nil || startedAt != nil {
            AidenBotIntroHeader(subtitle: subtitle, startedAt: startedAt)
        }
    }

    /// Never a spinner or a blocking error (R14): the last transcript, or
    /// skeleton bubbles, with the person's own messages drawn at once.
    @ViewBuilder
    private var transcript: some View {
        if let model {
            ScrollViewReader { proxy in
                ScrollView {
                    // The intro sits above the lazy rows, not among them: a lazy
                    // stack only estimates an unbuilt row's height, and a tall
                    // first row would keep the content size, and the return to
                    // the reading place, from ever settling.
                    VStack(alignment: .leading, spacing: AidenSpacing.m) {
                        if bot != nil { introHeader(model: model) }
                        AidenTranscriptRowStack(spacing: 0, bottomAnchorID: "bottom") {
                            if model.showsSkeleton {
                                AidenBotSessionSkeletonBubbles(still: isUnreachable)
                                    .padding(.bottom, AidenSpacing.m)
                            }
                            AidenBotSettledTranscriptRows(
                                model: model,
                                entriesRevision: model.entriesRevision,
                                introStartedAt: bot != nil ? model.conversationStartedAt : nil,
                                botName: bot?.name ?? String(localized: "Bot"),
                                hasBot: bot != nil,
                                canWrite: canWrite,
                                canQuote: canQuoteIntoComposer,
                                canRequestConnections: canRequestConnections,
                                canRespondToProposals: canRespondToProposals,
                                supportsBotPeerExchanges: ownerConnection?.server?.supportsBotPeerExchanges == true,
                                retryableFailedTurnID: model.retryableFailedTurn?.id,
                                canRetryFailedTurn: canWrite && model.canSend && model.hasLoaded,
                                canSwitchModelOnFailedTurn: canWrite && !model.isRunning && model.hasLoaded,
                                isRetryingFailedTurn: model.inFlight.contains(.retry),
                                sentConnectionRequests: model.sentConnectionRequests,
                                respondingProposals: model.respondingProposals,
                                respondingBotUX: model.respondingBotUX,
                                revealedFooterID: footerReveal.shownID,
                                copiedMessageID: copiedMessageID,
                                onTapMessage: { messageID in revealFooter { $0.tapMessage(messageID) } },
                                onTouchFooter: { revealFooter { $0.touchFooter() } },
                                onCopyMessage: { message in copyMessage(message) },
                                onSelectText: { text in selectTextRequest = AidenSelectTextRequest(text: text) },
                                onAskAbout: canQuoteIntoComposer ? { selection in quoteIntoComposer(selection) } : nil,
                                onSwitchModel: canWrite ? { pushRoute = .settings(.model) } : nil,
                                onOpenMemory: { pushRoute = .profile(opens: .memory) },
                                onOpenPeerExchange: { exchangeID in _ = sheetMachine.handle(.openPeerExchange(exchangeID)) },
                                onRowFrame: { id, frame in rowFrameChanged(frame, for: id, proxy: proxy) }
                            )
                            .equatable()
                            AidenBotSessionPartialRow(model: model) { partial in
                                assistantBubble(partial, interrupted: false, isStreaming: true)
                                    .padding(.top, AidenSpacing.m)
                            }
                            queuedRows(model)
                            outgoingRows(model)
                            ForEach(model.openIssues.filter { issue in
                                issue.isAvailable(accessRequests: ownerConnection?.installation.hasNegotiatedAccess(to: .botAccessRequests) == true)
                            }) { issue in
                                // Revision 42: a "Needs you" card from the host.
                                AidenBotIssueCardView(
                                    issue: issue,
                                    canAct: canWrite && model.canActOnIssue,
                                    isBusy: model.actingIssue?.id == issue.id,
                                    onAct: { action in Task { await model.actOnIssue(issue, action: action) } }
                                )
                                .padding(.top, AidenSpacing.m)
                                .id("issue:\(issue.id)")
                            }
                            if let approval = model.approval {
                                approvalCard(approval, model: model)
                                    .padding(.top, AidenSpacing.m)
                            } else if let answered = model.approvalAnsweredButton {
                                AidenApprovalAnsweredLine(button: answered)
                                    .padding(.top, AidenSpacing.m)
                            }
                            AidenBotStatusLineView(model: model)
                                .padding(.top, AidenSpacing.s)
                        }
                    }
                    .padding(.horizontal, AidenSpacing.xl)
                    .padding(.vertical, AidenSpacing.m)
                    .aidenReadableColumn()
                    .coordinateSpace(.named(AidenTranscriptRowSpace.name))
                    .background {
                        AidenChatScrollObserver(
                            onFollowEvent: handleFollowEvent,
                            onMetrics: { follow.updateMetrics($0) }
                        )
                    }
                }
                .defaultScrollAnchor(.bottom, for: .initialOffset)
                .onScrollPhaseChange { _, phase, context in
                    // Only the reader moves the reading place, not a layout pass
                    // on the way back to it.
                    guard phase == .idle, !follow.holdsPlace else { return }
                    parts.readingPlace = follow.isFollowing
                        ? nil
                        : place(in: context.geometry, model: model) ?? parts.readingPlace
                }
                .onChange(of: follow.isFollowing) { _, following in
                    if following { parts.readingPlace = nil }
                }
                // A rebuilt screen (an iPhone Duo opening or closing) starts at
                // the latest; the reader goes back to their place, and again as
                // the rows measure, until they scroll or ask for the latest.
                .onAppear { startReturningToReadingPlace(proxy, model: model) }
                .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { _ in
                    startReturningToReadingPlace(proxy, model: model)
                }
                .onScrollGeometryChange(for: CGSize.self) { $0.contentSize } action: { _, _ in
                    guard follow.holdsPlace else { return }
                    returnToReadingPlace(proxy, model: model)
                }
                .onScrollGeometryChange(for: CGFloat.self) { geometry in
                    geometry.containerSize.height
                } action: { _, height in
                    parts.visibleHeight = height
                    if follow.holdsPlace { returnToReadingPlace(proxy, model: model) }
                }
                .defaultScrollAnchor(
                    AidenChatScrollPolicy.sizeChangeAnchor(shouldFollowLatest: follow.isFollowing),
                    for: .sizeChanges
                )
                .scrollDismissesKeyboard(.interactively)
                .gesture(AidenTranscriptTap {
                    composerSession.putAwayKeyboard()
                    revealFooter { $0.tapTranscript() }
                })
                .aidenReportsTranscriptFit(to: follow)
                .aidenOnComposerInsetChange { followIfAtEnd(proxy) }
                .onChange(of: model.approval?.waitId) { _, waitId in
                    guard waitId != nil else { return }
                    composerSession.putAwayKeyboard()
                    followIfAtEnd(proxy)
                }
                .onChange(of: model.entriesRevision) { _, _ in followIfAtEnd(proxy) }
                .background {
                    AidenBotSessionPartialFollow(model: model) { followIfAtEnd(proxy) }
                }
                .onChange(of: model.queued.count) { _, _ in followIfAtEnd(proxy) }
                .onChange(of: model.outgoing.count) { _, _ in followIfAtEnd(proxy) }
                .onChange(of: ownSendScroll) { _, _ in sendScroll(proxy) }
                .onAppear { follow.setStreaming(model.isRunning) }
                .onChange(of: reduceMotion, initial: true) { _, reduce in
                    model.pacesPartialReveal = !reduce
                }
                .onChange(of: model.isRunning) { _, running in follow.setStreaming(running) }
                .overlay(alignment: .bottom) {
                    if follow.showsJumpButton {
                        AidenChatJumpToLatestButton {
                            jumpToLatest(proxy)
                        }
                        .padding(.bottom, 10)
                        .transition(reduceMotion ? .opacity : .opacity.combined(with: .scale(scale: 0.96, anchor: .bottom)))
                    }
                }
                .aidenAnimation(.fade, value: follow.showsJumpButton)
            }
        } else {
            ScrollView {
                AidenBotSessionSkeletonBubbles(still: isUnreachable)
                    .padding(.horizontal, AidenSpacing.xl)
                    .padding(.vertical, AidenSpacing.m)
                    .aidenReadableColumn()
            }
            .scrollDisabled(true)
        }
    }

    private var canQuoteIntoComposer: Bool {
        guard let model else { return false }
        return canCompose && model.canSend && !model.composerIsHeld && !model.composerHeldForPlan
    }

    private func quoteIntoComposer(_ selection: String) {
        guard canQuoteIntoComposer,
              let updated = AidenSelectionQuote.draft(quoting: selection, into: composerSession.text) else { return }
        composerSession.text = updated
        composerSession.raiseKeyboard()
    }

    private func revealFooter(_ change: (inout AidenMessageFooterReveal) -> Void) {
        var next = footerReveal
        change(&next)
        guard next.shownID != footerReveal.shownID else {
            footerReveal = next
            return
        }
        withAidenMotion(.fade, reduceMotion: reduceMotion) { footerReveal = next }
    }

    private func copyMessage(_ message: AidenBotSessionMessage) {
        guard !message.text.isEmpty else { return }
        UIPasteboard.general.string = message.text
        haptics?.play(.selection)
        if message.role == .assistant {
            copyFeedbackTask?.cancel()
            copiedMessageID = message.id
            copyFeedbackTask = Task { @MainActor in
                try? await Task.sleep(for: .milliseconds(1_800))
                guard !Task.isCancelled else { return }
                if copiedMessageID == message.id { copiedMessageID = nil }
            }
        } else {
            AccessibilityNotification.Announcement("Copied").post()
        }
    }

    private var pendingImageMessageAttachments: [AidenMessageAttachment] {
        composerSession.attachments
            .filter { $0.kind == .image }
            .map {
                AidenMessageAttachment(
                    id: $0.id,
                    name: $0.name,
                    mimeType: $0.mimeType,
                    kind: .image,
                    size: $0.size
                )
            }
    }

    private func rowFrameChanged(_ frame: CGRect?, for id: String, proxy: ScrollViewProxy) {
        // The place's row measured at a new height after the reader was
        // brought back: bring them back again.
        guard parts.setRowFrame(frame, for: id, from: rowFrameScreen), follow.holdsPlace, let model else { return }
        returnToReadingPlace(proxy, model: model)
    }

    /// Where the reader is now: the first row across the visible top.
    private func place(in geometry: ScrollGeometry, model: AidenBotSessionModel) -> AidenReadingPlace? {
        let rows = AidenBotTranscriptRow.rows(for: model.entries)
            .compactMap { row in parts.rowFrames[row.id].map { (id: row.id, frame: $0) } }
        return AidenReadingPlace.at(top: geometry.contentOffset.y + geometry.contentInsets.top, rows: rows)
    }

    private func startReturningToReadingPlace(_ proxy: ScrollViewProxy, model: AidenBotSessionModel) {
        guard parts.readingPlace != nil else { return }
        follow.handle(.holdPlace)
        returnToReadingPlace(proxy, model: model)
    }

    private func returnToReadingPlace(_ proxy: ScrollViewProxy, model: AidenBotSessionModel) {
        guard let place = parts.readingPlace, !follow.isFollowing else { return }
        Task { @MainActor in
            await Task.yield()
            guard parts.readingPlace == place, !follow.isFollowing else { return }
            // The place's row is gone: nothing to go back to.
            guard AidenBotTranscriptRow.rows(for: model.entries).contains(where: { $0.id == place.rowID }) else {
                parts.readingPlace = nil
                follow.handle(.releasePlace)
                return
            }
            let anchor = place.anchor(rowHeight: parts.rowFrames[place.rowID]?.height, viewHeight: parts.visibleHeight)
            proxy.scrollTo(place.rowID, anchor: anchor)
        }
    }

    private func handleFollowEvent(_ event: AidenChatScrollPolicy.FollowEvent) {
        switch event {
        case .userScrollBegin, .userDragBegan:
            clearSendScrollInFlight()
        default:
            break
        }
        follow.handle(event)
    }

    private func clearSendScrollInFlight() {
        sendScrollReleaseTask?.cancel()
        sendScrollReleaseTask = nil
        isSendScrollInFlight = false
    }

    private func followIfAtEnd(_ proxy: ScrollViewProxy) {
        guard !isSendScrollInFlight else { return }
        follow.scheduleFollowScroll(isUserInitiated: false, animated: false) { _ in
            proxy.scrollTo("bottom", anchor: .bottom)
        }
    }

    private func sendScroll(_ proxy: ScrollViewProxy) {
        sendScrollReleaseTask?.cancel()
        isSendScrollInFlight = true
        follow.scheduleSendScroll(reduceMotion: reduceMotion) { animation in
            withAnimation(animation) {
                proxy.scrollTo("bottom", anchor: .bottom)
            }
        }
        let releaseDelayMs = reduceMotion ? 60 : 320
        sendScrollReleaseTask = Task { @MainActor in
            try? await Task.sleep(for: .milliseconds(releaseDelayMs))
            guard !Task.isCancelled else { return }
            isSendScrollInFlight = false
            sendScrollReleaseTask = nil
        }
    }

    private func jumpToLatest(_ proxy: ScrollViewProxy) {
        follow.scheduleFollowScroll(isUserInitiated: true, animated: true) { animated in
            if animated {
                withAidenMotion(.fade, reduceMotion: reduceMotion) {
                    proxy.scrollTo("bottom", anchor: .bottom)
                }
            } else {
                proxy.scrollTo("bottom", anchor: .bottom)
            }
        }
    }

    /// The Mac can't be reached right now: skeletons hold still instead of shimmering.
    private var isUnreachable: Bool {
        if startFailed { return true }
        if case .offline = ownerConnection?.connectionState { return true }
        guard let model else { return false }
        if case .unreachable = aidenBotConnectionHint(for: model, nowMs: Int(Date().timeIntervalSince1970 * 1_000)) {
            return true
        }
        return false
    }

    private var effectiveBannerConnectionState: AidenRemoteConnectionState {
        if startFailed {
            return .offline(message: AidenBotSessionCopy.unreachable)
        }
        if let state = ownerConnection?.connectionState, state != .connected {
            return state
        }
        if let model,
           let hint = aidenBotConnectionHint(for: model, nowMs: Int(Date().timeIntervalSince1970 * 1_000)) {
            switch hint {
            case .connecting:
                return .connecting
            case let .unreachable(message):
                return .offline(message: message)
            }
        }
        return .connected
    }

    private var dockBanner: AidenDockBannerModel? {
        _ = reconnectGraceTick
        if let model,
           model.statusLine(nowMs: Int(Date().timeIntervalSince1970 * 1_000))?.display.phase == "reconnecting" {
            return nil
        }
        let state = effectiveBannerConnectionState
        let machineName = coordinator.machineName(of: openedOn) ?? String(localized: "your computer")
        return AidenDockBannerModel(
            state: state,
            machineName: machineName,
            gracePolicy: reconnectGrace
        )
    }

    private func handleDockBannerAction(_ action: AidenDockBannerModel.Action) {
        switch action {
        case .retry:
            haptics?.play(.selection)
            reconnectGrace.update(for: .connecting, manualRetry: true)
            reconnectGraceTick &+= 1
            if startFailed {
                startFailed = false
                startAttempt += 1
            } else {
                Task {
                    await ownerConnection?.connect(errorReporting: .none)
                    await model?.load()
                }
            }
        case .pairAgain:
            haptics?.play(.selection)
            dismiss()
        }
    }

    @ViewBuilder
    private func queuedRows(_ model: AidenBotSessionModel) -> some View {
        let queued = model.queued
        let cornersPlan = AidenUserBubbleCorners.plan(
            queued.map { AidenUserBubbleCorners.Member(isQueued: $0.mode == .queue, hasAttachmentsAbove: false, endsRun: false) }
        )
        ForEach(Array(queued.enumerated()), id: \.element.submissionId) { index, message in
            let corners = cornersPlan[index] ?? .single
            queuedLook(message.text, mode: message.mode, corners: corners)
                .padding(.top, corners.joinsAbove ? AidenUserBubbleCorners.stackSpacing : AidenSpacing.m)
        }
    }

    @ViewBuilder
    private func outgoingRows(_ model: AidenBotSessionModel) -> some View {
        let outgoing = model.outgoing
        let cornersPlan = AidenUserBubbleCorners.plan(
            outgoing.map { message in
                let look = model.look(of: message)
                let isQueued: Bool = if case .queued(.queue) = look { true } else { false }
                let isFailed = look == .failed
                return AidenUserBubbleCorners.Member(
                    isQueued: isQueued,
                    hasAttachmentsAbove: !message.attachments.isEmpty,
                    endsRun: isFailed
                )
            }
        )
        ForEach(Array(outgoing.enumerated()), id: \.element.id) { index, message in
            let corners = cornersPlan[index] ?? .single
            outgoingBubble(message, model: model, corners: corners)
                .padding(.top, corners.joinsAbove ? AidenUserBubbleCorners.stackSpacing : AidenSpacing.m)
        }
    }

    /// A user bubble the Mac's transcript doesn't hold yet: a Queued message,
    /// or one of the person's own on its way.
    private func pendingBubble<Caption: View>(
        _ text: String,
        faded: Bool,
        corners: AidenUserBubbleCorners = .single,
        attachments: [AidenAttachmentReference] = [],
        @ViewBuilder caption: () -> Caption
    ) -> some View {
        VStack(alignment: .trailing, spacing: AidenSpacing.xs) {
            if !attachments.isEmpty {
                AidenBotAttachmentChips(
                    attachments: attachments,
                    sentArrivalTracker: sendArrivalTracker
                )
            }
            // Waiting reads in the quieter text colour, which keeps 4.5:1 on the bubble.
            if !text.isEmpty {
                AidenUserBubbleWidthLayout {
                    AidenUserBubbleFoldView(accessibilityText: text) {
                        Text(verbatim: text)
                            .font(.body)
                            .foregroundStyle(faded ? Color(aidenHex: aidenBotPendingTextHex(palette)) : palette.foreground)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    .padding(.horizontal, AidenSpacing.l)
                    .padding(.vertical, 11)
                    .background(palette.softFill, in: corners.shape(radius: 22))
                }
            }
            caption()
                .font(.caption)
                .foregroundStyle(palette.secondary)
        }
        .frame(maxWidth: .infinity, alignment: .trailing)
    }

    private func queuedLook(
        _ text: String,
        mode: AidenStreamInputMode,
        corners: AidenUserBubbleCorners = .single,
        attachments: [AidenAttachmentReference] = []
    ) -> some View {
        // A queued message waits for the reply; a steer has already joined it.
        pendingBubble(text, faded: mode == .queue, corners: corners, attachments: attachments) {
            if mode == .queue {
                Text(AidenBotSessionCopy.queued)
            }
        }
        .accessibilityElement(children: .combine)
        .accessibilityHint(mode == .queue ? "Sends when the current reply finishes" : "")
    }

    /// The person's own message before the Mac's transcript shows it (R14).
    @ViewBuilder
    private func outgoingBubble(
        _ message: AidenBotOutgoingMessage,
        model: AidenBotSessionModel,
        corners: AidenUserBubbleCorners = .single
    ) -> some View {
        let shouldAnimate = sendArrivalTracker.shouldAnimate(message.id)
        Group {
            switch model.look(of: message) {
            case .sending, .sent:
                // It looks sent at once and stays that way while the Mac takes it:
                // the status line carries the wait, and only a send that fails says so.
                pendingBubble(message.text, faded: false, corners: corners, attachments: message.attachments) { EmptyView() }
            case let .queued(mode):
                queuedLook(message.text, mode: mode, corners: corners, attachments: message.attachments)
            case .failed:
                let expired = model.attachmentsExpired(message)
                pendingBubble(message.text, faded: false, corners: corners, attachments: message.attachments) {
                    let statusLabel = Label(
                        expired ? AidenBotSessionCopy.attachmentsExpired : AidenBotSessionCopy.couldNotSend,
                        systemImage: "exclamationmark.circle.fill"
                    )
                    .labelStyle(.titleAndIcon)
                    .foregroundStyle(palette.dangerText)
                    .fixedSize(horizontal: false, vertical: true)
                    let retryButton = Button {
                        if expired {
                            sendArrivalTracker.complete(message.id)
                            for attachment in message.attachments where attachment.kind == .image {
                                sendArrivalTracker.complete("att:\(attachment.id)")
                            }
                            // The words go back in the composer; the files are picked again.
                            if let text = model.reattach(message.id, into: composerSession.text) {
                                composerSession.text = text
                                composerSession.raiseKeyboard()
                            }
                        } else {
                            Task { await model.retrySend(message.id) }
                        }
                    } label: {
                        Text(expired ? AidenBotSessionCopy.attachAgain : AidenBotSessionCopy.tryAgain)
                            .font(.caption.weight(.semibold))
                            .foregroundStyle(palette.accent)
                            .frame(minWidth: 44, minHeight: 44)
                            .contentShape(Rectangle())
                    }
                    .disabled(!canCompose)
                    let discardButton = Button {
                        sendArrivalTracker.complete(message.id)
                        for attachment in message.attachments where attachment.kind == .image {
                            sendArrivalTracker.complete("att:\(attachment.id)")
                        }
                        model.discardSend(message.id)
                    } label: {
                        Image(systemName: "xmark")
                            .font(.caption.weight(.semibold))
                            .frame(width: 44, height: 44)
                            .contentShape(Rectangle())
                    }
                    .accessibilityLabel(AidenBotSessionCopy.removeMessage)

                    ViewThatFits(in: .horizontal) {
                        HStack(spacing: 6) {
                            statusLabel
                            Text("·")
                                .accessibilityHidden(true)
                            retryButton
                            discardButton
                        }
                        VStack(alignment: .trailing, spacing: AidenSpacing.xs) {
                            statusLabel
                            HStack(spacing: 6) {
                                retryButton
                                discardButton
                            }
                        }
                    }
                    .buttonStyle(.plain)
                }
                .accessibilityElement(children: .contain)
            }
        }
        .aidenUserSendArrival(active: shouldAnimate) {
            let messageID = message.id
            Task { @MainActor in
                try? await Task.sleep(for: .milliseconds(320))
                sendArrivalTracker.complete(messageID)
            }
        }
    }

    private func assistantBubble(_ text: String, interrupted: Bool, isStreaming: Bool = false) -> some View {
        VStack(alignment: .leading, spacing: AidenSpacing.xs) {
            AidenMarkdownView(content: text, isStreaming: isStreaming)
                .foregroundStyle(palette.foreground)
                .frame(maxWidth: .infinity, alignment: .leading)
                .opacity(interrupted ? 0.78 : 1)
            if interrupted {
                Label("Interrupted", systemImage: "pause.circle")
                    .aidenType(.footnote)
                    .foregroundStyle(palette.warningText)
                    .accessibilityIdentifier("bot.reply.interrupted")
            }
        }
        .accessibilityHint(interrupted ? "This answer was cut off" : "")
    }

    private var dockContent: AidenDockContent {
        guard let model else { return .composer(busy: false) }
        return .resolve(model.dockInput(
            connection: ownerConnection,
            hasSpendingNotice: spending.spending != nil && !model.needsModel && !model.isPaused
        ))
    }

    /// The composer is there at once; messages wait for the Mac (R14).
    private var dock: AidenChatDock {
        var config = AidenComposerConfig.bot()
        if let model {
            config.placeholder = composerPlaceholder(model)
            config.showsAttachments = model.attachmentsSupported
        }
        return AidenChatDock(
            content: dockContent,
            session: composerSession,
            config: config,
            actions: AidenDockActions(
                onSend: { if let model { submit(model, whenBusy: nil) } },
                stop: model.flatMap(dockStop)
            ),
            slots: AidenDockSlots(
                above: {
                    if let model {
                        dockNotices(model)
                    }
                },
                footer: {
                    if let model { footerCards(model) }
                },
                question: { stop in
                    if let model { questionCard(model, stop: stop) }
                },
                composer: { config in
                    if let model { composer(model, config: config) }
                }
            ),
            banner: dockBanner,
            onBannerAction: handleDockBannerAction
        )
    }

    private func dockStop(_ model: AidenBotSessionModel) -> AidenDockStop? {
        guard model.isRunning else { return nil }
        return AidenDockStop(
            label: String(localized: "Stop"),
            isEnabled: canWrite && !model.isStopping && !model.inFlight.contains(.stop),
            action: { Task { await model.stop() } }
        )
    }

    /// The Bot's A–E quick replies. A Bot question has no deadline.
    @ViewBuilder
    private func questionCard(_ model: AidenBotSessionModel, stop: AidenDockStop?) -> some View {
        if let question = model.question, !model.needsModel {
            AidenQuestionCard(
                prompt: AidenPendingQuestion(
                    id: question.waitId,
                    questions: question.questions,
                    expiresAt: .distantFuture,
                    canRespond: canWrite
                ),
                stop: stop,
                onSubmit: { request in Task { await model.answerQuestion(request) } }
            )
            .disabled(!canWrite || !model.canAnswerQuestion)
            .id(question.waitId)
        }
    }

    /// A tool approval sits in the transcript, as in a workspace chat, with the
    /// composer in view.
    @ViewBuilder
    private func approvalCard(_ approval: AidenRemoteBotApproval, model: AidenBotSessionModel) -> some View {
        if let card = approval.card {
            // Revision 61: the Mac's card, with Always among its own buttons.
            AidenTypedApprovalCard(
                card: card,
                canRespond: canRespondToApprovals,
                sendableScopes: model.sendableScopes(for: approval),
                answersEnabled: canRespondToApprovals && model.canAnswerApproval
            ) { button in
                Task { await model.answerApproval(button: button) }
            }
            .id(approval.waitId)
        } else {
            legacyApprovalCard(approval, model: model)
        }
    }

    private func legacyApprovalCard(_ approval: AidenRemoteBotApproval, model: AidenBotSessionModel) -> some View {
        VStack(spacing: 10) {
            if let count = approval.alwaysCount, model.allowedSupported {
                Text("You’ve allowed this \(count) times in the last 2 weeks.").font(.footnote).foregroundStyle(palette.secondary)
                Button("Always allow for \(bot?.name ?? "Bot")") { Task { await model.answerApproval(.allow, scope: .always) } }
                    .buttonStyle(AidenCapsuleButtonStyle(kind: .soft))
                    .disabled(!canRespondToApprovals || !model.canAnswerApproval)
            }
            // The workspace chat's approval card. Allow is hidden when the
            // Mac says this tool can only be denied from a phone.
            AidenApprovalCard(
                summary: approval.summary,
                toolName: approval.toolName,
                kind: .action,
                canRespond: canRespondToApprovals,
                hasRequiredWriteCapability: canRespondToApprovals,
                canAllow: approval.canAllow,
                scopes: [.once],
                onDeny: { Task { await model.answerApproval(.deny) } },
                onAllow: { _ in Task { await model.answerApproval(.allow) } }
            )
            .disabled(!canRespondToApprovals || !model.canAnswerApproval)
        }
        .id(approval.waitId)
    }

    /// What the Bot keeps above its footer cards, whatever holds the composer's place.
    @ViewBuilder
    private func dockNotices(_ model: AidenBotSessionModel) -> some View {
        // An offline Bot keeps its composer for the outbox, so its question stays
        // in view above it until the machine can take an answer.
        if dockContent != .question {
            questionCard(model, stop: nil)
        }
        if let notice = model.approvalSuccessNotice { Text(notice).font(.footnote).foregroundStyle(palette.secondary) }
        if let notice = model.botUXNotice {
            // Revision 61: why an Undo didn't happen.
            Text(notice).font(.footnote).foregroundStyle(palette.secondary)
                .onTapGesture { model.clearBotUXNotice() }
        }
        if let plan = model.plan, model.plansSupported {
            AidenBotPlanCard(plan: plan, botName: bot?.name ?? "Bot",
                canAnswer: canWrite && model.canRespondToPlan(plan), error: model.planError,
                onRespond: { decision in Task { await model.respondToPlan(decision) } })
                .id(plan.planId)
        }
        if let request = model.accessRequest, ownerConnection?.installation.hasNegotiatedAccess(to: .botAccessRequests) == true {
            AidenBotAccessRequestCard(request: request, botName: bot?.name ?? "Bot",
                showsApprovalCount: ownerConnection?.installation.hasNegotiatedAccess(to: .botAllowed) == true,
                canAnswer: canWrite && model.canAnswerAccessRequest,
                onAnswer: { choice in Task { await model.answerAccessRequest(choice) } })
                .id(request.waitId)
        }
        if let notice = model.accessSuccessNotice {
            Text(notice)
                .font(.footnote)
                .foregroundStyle(palette.successText)
                .accessibilityIdentifier("bot_access_success_notice")
        }
    }

    /// Hand-off, spending, needs a model, paused and interrupted. Each keeps its
    /// own actions, and several can show at once.
    @ViewBuilder
    private func footerCards(_ model: AidenBotSessionModel) -> some View {
        if let handoff = model.handoff {
            // Revision 37: the step the Bot handed back. A sign-in is
            // finished on the Mac; any other step is Done or Skip here.
            AidenBotHandoffCard(
                handoff: handoff,
                canAnswer: canWrite && model.canAnswerHandoff,
                isFinishing: model.inFlight.contains(.openHandoffOnMac),
                macPrompt: model.handoffMacPrompt.flatMap { $0.waitId == handoff.waitId ? $0.text : nil },
                onDone: { Task { await model.answerHandoff(.done) } },
                onSkip: { Task { await model.answerHandoff(.skipped) } },
                onFinishOnMac: { Task { await model.finishHandoffOnMac() } },
                twoStep: ownerConnection?.installation.offersBotUX == true
            )
            .id(handoff.waitId)
        }
        if let current = spending.spending, !model.needsModel, !model.isPaused {
            AidenSpendingNotice(
                spending: current,
                botName: bot?.name,
                isAllowing: spending.isAllowing,
                canAllow: canWrite,
                errorMessage: spending.errorMessage,
                onAllowMore: { Task { await spending.allowMore(transport: spendingTransport) } }
            )
        }
        if model.needsModel {
            AidenBotNeedsModelCard(
                botName: bot?.name ?? "this Bot",
                canSetUp: canWrite,
                onSetUp: { pushRoute = .settings(.model) }
            )
        } else if model.isPaused {
            AidenBotPausedCard(
                botName: bot?.name ?? "This Bot",
                isBusy: model.inFlight.contains(.unpause),
                canAct: canWrite,
                onResume: { Task { await model.unpause() } }
            )
        } else if model.isInterrupted {
            AidenBotInterruptedCard(
                isAccessBlocked: model.isAccessBlocked,
                isBusy: model.inFlight.contains(.resume) || model.inFlight.contains(.dismiss) || model.resumeModel?.busy == true,
                canAct: canWrite,
                onResume: { Task { await model.resume() } },
                onDismiss: { Task { await model.dismiss() } },
                onReviewAccess: { pushRoute = .settings(.access) }
            )
        }
    }

    /// The draft clears at once and the bubble shows (R14); a refused message
    /// comes back to the composer. While a step waits (revision 37), the text
    /// is its note instead and Send marks the step done, when the card's own
    /// Done could (connected); staged photos or files say to wait.
    private func submit(_ model: AidenBotSessionModel, whenBusy mode: AidenStreamInputMode?) {
        guard !model.composerHeldForPlan else { return }
        // The busy pill and the held Send come here without the surface's own
        // Send, so dictation ends here too: nothing may land after the words go.
        composerSession.stopVoice()
        if model.composerAnswersHandoff {
            let note = composerSession.text
            let connected = canWrite
            composerSession.text = ""
            Task {
                guard !(await model.answerHandoffFromComposer(note, connected: connected)) else { return }
                // The answer can outlast this machine on the screen: `text` writes to
                // whichever model owns the draft now, and a note stays off another machine.
                let owner = composerSession.draftOwner as? AidenBotSessionModel
                if owner?.owner.instanceId == model.owner.instanceId {
                    if composerSession.text.isEmpty { composerSession.text = note }
                } else if model.draft.isEmpty {
                    // Saved under its own machine, if that machine is still paired.
                    model.draft = note
                }
            }
            return
        }
        guard composerSession.hasContent, !model.isPreparingAttachments else { return }
        let text = composerSession.text
        composerSession.text = ""
        // The person's own message scrolls into view wherever they were reading.
        ownSendScroll += 1
        Task {
            var markedIDs: [String] = []
            let sent = await model.send(text, whenBusy: mode) { enqueued in
                markedIDs.append(enqueued.id)
                sendArrivalTracker.markSent(enqueued.id)
                for attachment in enqueued.attachments where attachment.kind == .image {
                    let key = "att:\(attachment.id)"
                    markedIDs.append(key)
                    sendArrivalTracker.markSent(key)
                }
            }
            if !sent {
                for id in markedIDs { sendArrivalTracker.complete(id) }
                if composerSession.text.isEmpty {
                    composerSession.text = text
                }
            }
        }
    }

    /// Steer or Queue while the Bot works (desktop and Android parity): the mode's
    /// name sends in that mode; touch and hold for the menu, which works with an
    /// empty draft too, so the mode can be picked before typing.
    private func busyPill(_ model: AidenBotSessionModel) -> some View {
        let available = canCompose && model.canSend && !model.composerHeldForPlan
        let enabled = available && composerSession.hasContent && !model.isPreparingAttachments
        return AidenComposerRunInputPill(
            title: busyMode.busyLabel,
            actionLabel: busyMode.busyActionLabel,
            canSubmit: enabled,
            onSubmit: { submit(model, whenBusy: busyMode) },
            modeMenu: {
                ForEach(AidenStreamInputMode.busyModes, id: \.self) { mode in
                    Button {
                        if busyMode != mode { haptics?.play(.selection) }
                        busyMode = mode
                    } label: {
                        if busyMode == mode {
                            Label { Text(mode.busyLabel); Text(mode.busyDetail) } icon: { Image(systemName: "checkmark") }
                        } else {
                            Text(mode.busyLabel)
                            Text(mode.busyDetail)
                        }
                    }
                    .accessibilityAddTraits(busyMode == mode ? .isSelected : [])
                }
            }
        )
        .disabled(!available)
    }

    /// The shared surface: the +, the field and the send controls on one row.
    private func composer(_ model: AidenBotSessionModel, config: AidenComposerConfig) -> some View {
        AidenComposerSurface(
            session: composerSession,
            config: config,
            controls: model.composerControls(connection: ownerConnection, hasContent: composerSession.hasContent),
            onSend: { submit(model, whenBusy: nil) },
            onStop: model.isRunning ? { Task { await model.stop() } } : nil,
            accessory: {
                if !composerSession.attachments.isEmpty || !model.stagingAttachments.isEmpty {
                    pendingAttachments(model)
                        .transition(.move(edge: .bottom).combined(with: .opacity))
                }
            },
            attachButton: { attachButton(model) },
            busyControl: {
                if model.composerAnswersHandoff || model.composerIsHeld {
                    // A waiting step's note goes with a plain Send, never Steer or Queue,
                    // and a held composer offers neither.
                    AidenComposerSendButton(
                        label: model.composerSendLabel,
                        isEnabled: model.canSendFromComposer(connection: ownerConnection, hasContent: composerSession.hasContent)
                    ) {
                        submit(model, whenBusy: nil)
                    }
                } else if model.offersBusyModes {
                    busyPill(model)
                }
            }
        )
        .background {
            GeometryReader { proxy in
                let minY = (proxy.frame(in: .named(AidenBotComposerCoordinateSpace.name)).minY * 2).rounded() / 2
                Color.clear.preference(
                    key: AidenComposerTopYPreferenceKey.self,
                    value: minY
                )
            }
        }
        .aidenAnimation(
            .change,
            value: composerSession.attachments.isEmpty && model.stagingAttachments.isEmpty
        )
    }

    private func composerPlaceholder(_ model: AidenBotSessionModel) -> String {
        if model.composerHeldForPlan { return "Review the plan to continue" }
        if model.isPaused { return AidenBotSessionCopy.pausedPlaceholder(bot?.name ?? "This Bot") }
        switch model.handoff?.kind {
        case .action:
            return model.composerHeldForNoNote
                ? AidenBotSessionCopy.handoffNoNotePlaceholder
                : AidenBotSessionCopy.handoffNotePlaceholder
        case .signIn: return AidenBotSessionCopy.signInPlaceholder
        case nil: return AidenBotIntroCopy.composerPlaceholder(name: bot?.name)
        }
    }

    /// The workspace chat's +: Files, Camera and Photos on tap; quick-photo strip on long-press.
    private func attachButton(_ model: AidenBotSessionModel) -> some View {
        let canOpen = canCompose && canWrite && model.canAttach
        let canQuickPick = canOpen && !attachmentPicker.isPresented
        return AidenComposerAttachButton(
            isOpen: attachmentPicker.isPresented,
            isBusy: model.isAttaching || !model.stagingAttachments.isEmpty,
            showsSpinner: model.stagingAttachments.isEmpty && model.uploadProgress == nil,
            hint: canQuickPick
                ? String(localized: "Tap for attachment options, or touch and hold for quick photos")
                : String(localized: "Attach a photo or a text file"),
            coordinateSpace: AidenBotComposerCoordinateSpace.name,
            action: { toggleAttachmentPicker(model) },
            onLongPress: canQuickPick ? { openQuickPhotos(model) } : nil
        )
        .disabled(!canOpen && !attachmentPicker.isPresented)
    }

    /// The photos and files waiting to go with the next message.
    private func pendingAttachments(_ model: AidenBotSessionModel) -> some View {
        AidenComposerAttachmentStrip(
            pendingAttachments: composerSession.attachments,
            stagingStore: model.attachmentStagingStore,
            loadImageData: { attachment in
                model.attachmentImageData(attachment.id)
            },
            onRemovePending: { attachment in
                Task { await model.removeAttachment(attachment.id) }
            },
            onCancelStaging: { id in
                model.cancelStagingAttachment(id: id)
            },
            onPreviewPending: { attachment in
                guard attachment.kind == .image else { return }
                pendingAttachmentPreview = AidenAttachmentGallerySelection(id: attachment.id)
            }
        )
    }

    private func toggleAttachmentPicker(_ model: AidenBotSessionModel) {
        if attachmentPicker.isPresented {
            attachmentPicker.dismiss()
            return
        }
        guard canCompose, canWrite, model.canAttach else { return }
        attachmentPicker.openMenu()
    }

    private func openQuickPhotos(_ model: AidenBotSessionModel) {
        guard canCompose, canWrite, model.canAttach, !attachmentPicker.isPresented else { return }
        attachmentPicker.openQuickPhotos()
    }

    /// Revision 50: this phone holds `attachments:raw` on the connected Mac.
    private var rawImageUploadsGranted: Bool {
        ownerConnection?.server?.supportsRawUploads == true
    }

    private func attachQuickPhoto(_ selection: AidenQuickPhotoSelection, model: AidenBotSessionModel) {
        attachmentPicker.dismiss()
        guard canWrite, model.canAttach else { return }
        model.rawImageUploads = rawImageUploadsGranted
        model.stageAndAttach([.quickPhoto(selection)])
    }

    private func attachSelectedPhotos(_ model: AidenBotSessionModel) {
        guard canWrite, !model.isPreparingAttachments,
              let commit = attachmentPicker.beginCommit(pendingCount: model.pendingAttachments.count) else { return }
        let items = commit.assets.map(AidenAttachmentStageItem.photoAsset)
        model.rawImageUploads = rawImageUploadsGranted
        guard let task = model.stageAndAttach(items) else {
            attachmentPicker.finishCommit(commit.id)
            return
        }
        Task { @MainActor in
            _ = await task.value
            attachmentPicker.finishCommit(commit.id)
        }
    }

    private func attachCapturedPhoto(_ data: Data, model: AidenBotSessionModel) {
        attachmentPicker.dismiss()
        guard canWrite, model.canAttach else { return }
        model.rawImageUploads = rawImageUploadsGranted
        model.stageAndAttach([.cameraCapture(data)])
    }

    private func attachImportedFiles(_ urls: [URL]) {
        guard let model, canWrite, !urls.isEmpty else { return }
        let items = urls.map(AidenAttachmentStageItem.fileURL)
        model.rawImageUploads = rawImageUploadsGranted
        model.stageAndAttach(items)
    }

    @MainActor
    private func start() async {
        let startKey = "\(machineID)|\(startAttempt)"
        if let running = parts.runningModel(for: startKey) {
            // A rebuilt screen (an iPhone Duo opening or closing) takes over
            // the conversation its last view left running.
            startFailed = false
            model = running
            running.setHapticsActive(isChatVisible)
            running.setResumeForegroundVisit(active: resumeVisitIsActive)
            await loadSummary()
            return
        }
        guard let context = try? coordinator.ownerContext(for: machineID),
              let client = try? coordinator.remoteClient(for: context) else {
            // No way to reach the Mac yet: say so, with Try again, instead of an endless skeleton.
            if model == nil { startFailed = true }
            return
        }
        startFailed = false
        // The chat opens on its last transcript and adopts the messages a
        // previous visit or launch left unsent (R14, R17).
        let model = AidenBotSessionModel(
            botID: botID,
            transport: client,
            owner: context,
            isOwnerLive: { [coordinator] in coordinator.isLive(context) },
            cacheKey: AidenBotSessionKey(instanceId: context.instanceId, deviceId: context.deviceId, botID: botID),
            allowedSupported: ownerConnection?.installation.hasNegotiatedAccess(to: .botAllowed) == true,
            plansSupported: ownerConnection?.installation.hasNegotiatedAccess(to: .botPlans) == true,
            isOwnerRetained: { [coordinator] in coordinator.isRetained(context) },
            speech: client,
            haptics: coordinator.haptics
        )
        model.setHapticsActive(isChatVisible)
        model.setResumeForegroundVisit(active: resumeVisitIsActive)
        model.routineModelsSupported = { [coordinator] in
            coordinator.botServer(on: context.instanceId)?.supportsBotRoutineModels == true
        }
        model.resumeModel = AidenBotResumeModel(botID: botID, transport: client,
            // The model's own foreground visit (`canResumeExecution`), not this
            // view's: a rebuilt screen's new view takes the model over.
            mayResume: { [weak model] in
                UIApplication.shared.applicationState == .active
                    && coordinator.isLive(context) && coordinator.botServer(on: context.instanceId)?.supportsBotRoutineModels == true
                    && coordinator.botConnectionState(on: context.instanceId) == .connected
                    && coordinator.botInstallation(on: context.instanceId)?.canWriteBots == true
                    && model?.canResumeExecution == true
            }, version: { [weak model] in model?.resumeConfirmationVersion ?? "released" },
            store: .shared, scope: .init(instanceID: context.instanceId, deviceID: context.deviceId, botID: botID))
        model.activitySupported = activitySupported
        model.attachmentsSupported = isAdvertised(AidenBotHostFeature.attachments)
        model.wording = AidenToolActivityPreference.wording(
            botWording: storedWording,
            hostOffersBotUX: ownerConnection?.installation.offersBotUX == true,
            showToolActivity: showToolActivity
        )
        let initialGrants = aidenBotSessionFeedGrants(ownerConnection?.installation)
        // G24: a hand-off that arrives while the person is away from this
        // chat (the app went to the background) alerts once, on this phone.
        let instanceID = context.instanceId
        let botID = botID
        model.onHandoffArrived = { handoff in
            let name = bot?.name ?? "Your Bot"
            Task { @MainActor in
                await AidenRunAlertNotifier.shared.notifyBotHandoff(
                    waitID: handoff.waitId,
                    kind: handoff.kind,
                    instanceID: instanceID,
                    botID: botID,
                    botName: name,
                    isChatOnScreen: true
                )
            }
        }
        // A model already here is this screen's last visit, or another machine's
        // chat. A late transcript must reach neither.
        if self.model != nil { composerSession.stopVoice() }
        self.model = model
        composerSession.draftOwner = model
        composerSession.attachmentOwner = model
        // Nothing waits on another: the first snapshot, the stream (with the
        // outbox it sends) and the Bot's detail start together.
        parts.run(model, for: startKey, grants: initialGrants)
        await loadSummary()
    }

    @MainActor
    private func loadSummary() async {
        guard let context = try? machineContext() else { return }
        if summary == nil,
           let cached = await AidenBotCache.shared.load(instanceId: context.instanceId, deviceId: context.deviceId),
           let bot = cached.list?.bots.first(where: { $0.id == botID }) {
            summary = bot
        }
        if let detail = try? await coordinator.remoteClient(for: context).bot(id: botID),
           coordinator.holds(context) {
            // Keep when the Bot list last saw it active for the profile line.
            summary = AidenBotSummary(detail: detail, listed: bot)
            storedWording = detail.chatActivity?.wording
            applyWording()
        }
    }
}

/// The conversation a durable Bot chat's Files open: this Bot's canonical
/// conversation (the same rule as Bots Home), or nil when it has none yet.
/// Conversations owned by another Bot are ignored.
func aidenBotSessionConversationChatID(
    botID: String,
    conversations: [AidenBotConversationItem]
) -> String? {
    aidenCanonicalBotConversations(conversations.filter { $0.botId == botID }).first?.chatId
}

extension AidenBotSessionModel {
    /// Messages are taken while the Mac is still connecting: they wait in the
    /// outbox and go out on connect (R14).
    static func canCompose(on connection: AidenHostConnection?) -> Bool {
        guard let connection, !AidenDockInput.isRevoked(connection) else { return false }
        return connection.installation.canWriteBots
    }

    /// Revision 37: a paused Bot takes nothing, and a waiting sign-in is
    /// finished on the Mac or skipped, so the composer waits for either.
    /// Revision 40: so does a password-or-code card, which takes no note.
    var composerIsHeld: Bool {
        isPaused || handoff?.kind == .signIn || composerHeldForNoNote
    }

    var composerSendLabel: String {
        composerAnswersHandoff ? String(localized: "Send and mark done") : String(localized: "Send")
    }

    func canSendFromComposer(connection: AidenHostConnection?, hasContent: Bool) -> Bool {
        let canCompose = Self.canCompose(on: connection)
        return canCompose && canSend && !composerHeldForPlan && !composerIsHeld && hasContent && !isPreparingAttachments
            && (!composerAnswersHandoff || (connection?.connectionState == .connected && canAnswerHandoff))
    }

    /// `connection` is the owner's. The mic follows the chat's: never into a field
    /// that takes nothing, and off while a reply runs. An offline machine can't
    /// hear a recording made for it, though its outbox will take typed words.
    func composerControls(
        connection: AidenHostConnection?,
        hasContent: Bool,
        voiceMode: AidenVoiceInputMode = .selected
    ) -> AidenComposerControls {
        let canCompose = Self.canCompose(on: connection)
        let fieldIsDisabled = !canCompose || composerIsHeld
        let machineCanHear = voiceMode == .onDevice || AidenDockInput.isOnline(connection)
        return AidenComposerControls(
            canSend: canSendFromComposer(connection: connection, hasContent: hasContent),
            sendLabel: composerSendLabel,
            canStop: canCompose && connection?.connectionState == .connected && !isStopping && !inFlight.contains(.stop),
            stopLabel: String(localized: "Stop"),
            fieldIsDisabled: fieldIsDisabled,
            // The busy pill takes the mic's place, as in a chat.
            offersMic: !offersBusyModes,
            micIsEnabled: !fieldIsDisabled && !isRunning && machineCanHear
        )
    }
}

extension AidenBotSessionCopy {
    static let couldNotSend = "Couldn’t send"
    static let tryAgain = "Try again"
    static let connecting = "Connecting…"
    static let removeMessage = "Remove message"
    static let unreachable = "Aiden couldn’t reach your computer. Try again."
}

/// The Steer/Queue pill's mode: Queue by default, kept while the Bot works, and
/// back to Queue when the turn ends (ruling 6, as in normal chats).
func aidenBotBusyMode(_ current: AidenStreamInputMode?, isRunning: Bool) -> AidenStreamInputMode {
    guard isRunning, let current else { return .queue }
    return current
}

/// The text of a message still waiting (Queued): the palette's quieter
/// text colour, nudged toward the main one only if a theme or contrast setting
/// leaves it under 4.5:1 on the bubble.
func aidenBotPendingTextHex(_ palette: AidenPalette) -> String {
    var hex = palette.secondaryHex
    var step = 0.0
    while aidenContrastRatio(hex, palette.raisedHex) < 4.5, step < 1 {
        step += 0.1
        hex = Color.mixHex(palette.secondaryHex, palette.foregroundHex, fraction: step)
    }
    return hex
}

/// WCAG 2 contrast between two `#RRGGBB` colours.
func aidenContrastRatio(_ first: String, _ second: String) -> Double {
    func luminance(_ hex: String) -> Double {
        let clean = hex.hasPrefix("#") ? String(hex.dropFirst()) : hex
        let value = Int(clean, radix: 16) ?? 0
        let channels = [(value >> 16) & 0xFF, (value >> 8) & 0xFF, value & 0xFF].map { channel -> Double in
            let c = Double(channel) / 255
            return c <= 0.03928 ? c / 12.92 : pow((c + 0.055) / 1.055, 2.4)
        }
        return 0.2126 * channels[0] + 0.7152 * channels[1] + 0.0722 * channels[2]
    }
    let (a, b) = (luminance(first), luminance(second))
    return (max(a, b) + 0.05) / (min(a, b) + 0.05)
}

/// The quiet hint under a Bot chat while the Mac isn't reachable (R14).
enum AidenBotConnectionHint: Equatable {
    /// "Connecting…": no snapshot yet, or the stream dropped.
    case connecting
    /// The first load failed: its message, with Try again. The chat stays usable
    /// and keeps reconnecting.
    case unreachable(String)
}

/// The hint to show, or nil when connected. While a turn runs the status line
/// already says "Reconnecting to your computer", so the hint stays out of the way.
@MainActor
func aidenBotConnectionHint(for model: AidenBotSessionModel, nowMs: Int) -> AidenBotConnectionHint? {
    guard model.isConnecting else { return nil }
    if model.statusLine(nowMs: nowMs)?.display.phase == "reconnecting" { return nil }
    if !model.hasLoaded, let message = model.errorMessage { return .unreachable(message) }
    return .connecting
}

/// The streamed answer so far. Only this row and `AidenBotSessionPartialFollow`
/// read `revealedPartial`, so Observation redraws just them on each revealed
/// token instead of the whole transcript.
private struct AidenBotSessionPartialRow<Bubble: View>: View {
    let model: AidenBotSessionModel
    @ViewBuilder let bubble: (String) -> Bubble

    var body: some View {
        if let partial = model.revealedPartial, !partial.isEmpty {
            bubble(partial)
                .id("partial")
        }
    }
}

/// Keeps the transcript following the streamed answer as it grows.
private struct AidenBotSessionPartialFollow: View {
    let model: AidenBotSessionModel
    let onChange: () -> Void

    var body: some View {
        Color.clear
            .onChange(of: model.revealedPartial) { _, _ in onChange() }
    }
}

/// Skeleton bubbles while a chat opens with nothing cached (R14), shaped like
/// the shell's Bot chat skeleton so nothing jumps; never a spinner.
private struct AidenBotSessionSkeletonBubbles: View {
    /// The Mac can't be reached: the shimmer stops, so nothing pretends to load.
    var still = false
    @Environment(\.aidenReduceMotion) private var reduceMotion

    var body: some View {
        let quiet = reduceMotion || still
        VStack(alignment: .leading, spacing: 14) {
            AidenBotSkeletonBlock(width: 206, height: 48, radius: 20, reduceMotion: quiet)
            AidenBotSkeletonBlock(width: 252, height: 70, radius: 20, reduceMotion: quiet)
            HStack {
                Spacer(minLength: 72)
                AidenBotSkeletonBlock(width: 164, height: 48, radius: 20, reduceMotion: quiet)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Loading chat")
    }
}

/// Pure layout planner for settled durable Bot transcript rows: computes
/// centered day/pause dividers (`AidenTranscriptDayDividerPolicy`), grouped
/// consecutive user bubble corners (`AidenUserBubbleCorners`), and exact row
/// spacing (4pt between consecutive user bubbles, 12pt otherwise).
enum AidenBotTranscriptLayout {
    struct Item: Equatable, Identifiable {
        let id: String
        let row: AidenBotTranscriptRow
        let corners: AidenUserBubbleCorners?
        let dayDivider: AidenTranscriptDayDividerPolicy.Divider?
        let topSpacing: CGFloat
    }

    static func items(
        for entries: [AidenBotSessionEntry],
        introStartedAt: Date?,
        now: Date = .now,
        calendar: Calendar = .current,
        locale: Locale = .current
    ) -> [Item] {
        let rows = AidenBotTranscriptRow.rows(for: entries)
        var dividers: [AidenTranscriptDayDividerPolicy.Divider?] = Array(repeating: nil, count: rows.count)
        var previousDate = introStartedAt
        for (index, row) in rows.enumerated() {
            guard case let .entry(.message(message)) = row,
                  let date = message.createdAt?.date else { continue }
            dividers[index] = AidenTranscriptDayDividerPolicy.divider(
                for: date,
                after: previousDate,
                now: now,
                calendar: calendar,
                locale: locale
            )
            previousDate = date
        }
        let members: [AidenUserBubbleCorners.Member?] = rows.enumerated().map { index, row in
            guard case let .entry(.message(message)) = row, message.role == .user else { return nil }
            return AidenUserBubbleCorners.Member(
                isQueued: false,
                hasAttachmentsAbove: dividers[index] != nil || message.label != nil,
                endsRun: false
            )
        }
        let cornersPlan = AidenUserBubbleCorners.plan(members)
        return rows.indices.map { index in
            let row = rows[index]
            let corners = cornersPlan[index]
            let divider = dividers[index]
            let topSpacing: CGFloat
            if index == 0 {
                topSpacing = 0
            } else if divider != nil {
                topSpacing = AidenSpacing.xl
            } else if corners?.joinsAbove == true {
                topSpacing = AidenUserBubbleCorners.stackSpacing
            } else {
                topSpacing = AidenSpacing.m
            }
            return Item(
                id: row.id,
                row: row,
                corners: corners,
                dayDivider: divider,
                topSpacing: topSpacing
            )
        }
    }

    private static let linkDetector: NSDataDetector? = try? NSDataDetector(
        types: NSTextCheckingResult.CheckingType.link.rawValue
    )

    /// Extracts distinct allowed web URLs from message text for zero-network
    /// link context menu actions (`Open in Safari`, `Copy Link`, `Share…`).
    static func webLinks(in text: String, limit: Int = 3) -> [URL] {
        guard text.contains("://"), let detector = linkDetector else {
            return []
        }
        let range = NSRange(text.startIndex..<text.endIndex, in: text)
        var seen: Set<String> = []
        var result: [URL] = []
        for match in detector.matches(in: text, options: [], range: range) {
            guard let url = match.url,
                  AidenLinkPolicy.isWebLink(url),
                  !AidenLinkPolicy.isUnsafeScheme(url),
                  seen.insert(url.absoluteString).inserted else { continue }
            result.append(url)
            if result.count >= limit { break }
        }
        return result
    }
}

/// Settled Bot transcript rows wrapped in an `Equatable` view keyed by
/// `entriesRevision` so streaming partial ticks skip every settled row in O(1).
private struct AidenBotSettledTranscriptRows: View, Equatable {
    let model: AidenBotSessionModel
    let entriesRevision: UInt64
    let introStartedAt: Date?
    let botName: String
    let hasBot: Bool
    let canWrite: Bool
    let canQuote: Bool
    let canRequestConnections: Bool
    let canRespondToProposals: Bool
    let supportsBotPeerExchanges: Bool
    let retryableFailedTurnID: String?
    let canRetryFailedTurn: Bool
    let canSwitchModelOnFailedTurn: Bool
    let isRetryingFailedTurn: Bool
    let sentConnectionRequests: Set<String>
    let respondingProposals: Set<String>
    let respondingBotUX: Set<String>
    let revealedFooterID: String?
    let copiedMessageID: String?
    let onTapMessage: (String) -> Void
    let onTouchFooter: () -> Void
    let onCopyMessage: (AidenBotSessionMessage) -> Void
    let onSelectText: (String) -> Void
    let onAskAbout: ((String) -> Void)?
    let onSwitchModel: (() -> Void)?
    let onOpenMemory: () -> Void
    let onOpenPeerExchange: (String) -> Void
    let onRowFrame: (String, CGRect?) -> Void

    @Environment(\.aidenPalette) private var palette
    @Environment(\.calendar) private var calendar
    @Environment(\.locale) private var locale

    static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.model === rhs.model
            && lhs.entriesRevision == rhs.entriesRevision
            && lhs.introStartedAt == rhs.introStartedAt
            && lhs.botName == rhs.botName
            && lhs.hasBot == rhs.hasBot
            && lhs.canWrite == rhs.canWrite
            && lhs.canQuote == rhs.canQuote
            && lhs.canRequestConnections == rhs.canRequestConnections
            && lhs.canRespondToProposals == rhs.canRespondToProposals
            && lhs.supportsBotPeerExchanges == rhs.supportsBotPeerExchanges
            && lhs.retryableFailedTurnID == rhs.retryableFailedTurnID
            && lhs.canRetryFailedTurn == rhs.canRetryFailedTurn
            && lhs.canSwitchModelOnFailedTurn == rhs.canSwitchModelOnFailedTurn
            && lhs.isRetryingFailedTurn == rhs.isRetryingFailedTurn
            && lhs.sentConnectionRequests == rhs.sentConnectionRequests
            && lhs.respondingProposals == rhs.respondingProposals
            && lhs.respondingBotUX == rhs.respondingBotUX
            && lhs.revealedFooterID == rhs.revealedFooterID
            && lhs.copiedMessageID == rhs.copiedMessageID
            && (lhs.onAskAbout == nil) == (rhs.onAskAbout == nil)
            && (lhs.onSwitchModel == nil) == (rhs.onSwitchModel == nil)
    }

    var body: some View {
        let items = AidenBotTranscriptLayout.items(
            for: model.entries,
            introStartedAt: introStartedAt,
            calendar: calendar,
            locale: locale
        )
        ForEach(items) { item in
            VStack(alignment: .leading, spacing: AidenSpacing.m) {
                if let divider = item.dayDivider {
                    AidenTranscriptDayDivider(divider: divider)
                }
                rowView(item)
            }
            .padding(.top, item.topSpacing)
            .id(item.id)
            .onGeometryChange(for: CGRect.self) {
                $0.frame(in: .named(AidenTranscriptRowSpace.name))
            } action: { frame in
                onRowFrame(item.id, frame)
            }
            .onDisappear { onRowFrame(item.id, nil) }
        }
    }

    @ViewBuilder
    private func rowView(_ item: AidenBotTranscriptLayout.Item) -> some View {
        switch item.row {
        case let .entry(entry):
            entryView(entry, corners: item.corners ?? .single)
        case let .memoryUpdated(_, texts):
            AidenBotMemoryUpdatedCaption(texts: texts, onOpen: onOpenMemory)
                .disabled(!hasBot)
        }
    }

    @ViewBuilder
    private func entryView(_ entry: AidenBotSessionEntry, corners: AidenUserBubbleCorners) -> some View {
        switch entry {
        case let .message(message):
            if message.role == .user {
                settledUserRow(message, corners: corners)
            } else {
                settledAssistantRow(message)
            }
        case let .connectCard(card):
            if card.status != .dismissed {
                AidenBotConnectCardView(
                    card: card,
                    canRequest: canRequestConnections,
                    requestSent: sentConnectionRequests.contains(card.pluginId)
                ) {
                    Task { await model.requestConnection(pluginId: card.pluginId) }
                }
            }
        case .notice:
            Text(AidenBotSessionCopy.sessionReset)
                .font(.footnote)
                .foregroundStyle(palette.secondary)
                .frame(maxWidth: .infinity)
        case let .failedTurn(turn):
            let isNewestTurn = retryableFailedTurnID == turn.id || model.entries.last?.id == turn.id
            let canRetryThisTurn = retryableFailedTurnID == turn.id && canRetryFailedTurn
            AidenBotFailedTurnCard(
                canRetry: canRetryThisTurn,
                isBusy: isNewestTurn && isRetryingFailedTurn,
                onRetry: { Task { await model.retry() } },
                onSwitchModel: isNewestTurn && canSwitchModelOnFailedTurn ? onSwitchModel : nil
            )
        case .memoryUpdate:
            EmptyView()
        case let .routineProposal(card):
            AidenBotRoutineProposalCardView(
                card: card,
                canRespond: canRespondToProposals,
                isBusy: respondingProposals.contains(card.proposalId),
                onRespond: { decision in
                    Task { await model.respondToProposal(card.proposalId, decision: decision) }
                }
            )
        case let .settingsChange(change):
            AidenBotSettingsChangeCardView(
                change: change,
                botName: botName,
                canRespond: canWrite,
                isBusy: respondingBotUX.contains(change.id),
                onRespond: { decision in Task { await model.respondToSettingsChange(change, decision: decision) } }
            )
        case let .skillProposal(proposal):
            AidenBotSkillProposalCardView(
                proposal: proposal,
                canRespond: canWrite,
                isBusy: respondingBotUX.contains(proposal.id),
                onRespond: { decision in Task { await model.respondToSkillProposal(proposal, decision: decision) } }
            )
        case let .lesson(lesson):
            AidenBotLessonCardView(
                lesson: lesson,
                canRespond: canWrite,
                isBusy: respondingBotUX.contains(lesson.id),
                onRespond: { decision in Task { await model.respondToLesson(lesson, decision: decision) } },
                onUndo: { Task { await model.removeLesson(lesson) } }
            )
        case let .memoryTidy(tidy):
            AidenBotMemoryTidyLine(
                tidy: tidy,
                canUndo: canWrite && !respondingBotUX.contains(tidy.id),
                onUndo: { Task { await model.undoMemoryTidy(tidy) } }
            )
        case let .peer(peer):
            if supportsBotPeerExchanges {
                AidenBotPeerTranscriptRow(peer: peer) { onOpenPeerExchange(peer.exchangeId) }
            }
        case let .sharedImage(image):
            // Revision 45: the image the Bot shared, read from the Mac when it is drawn.
            AidenMessageImageAttachmentsView(
                attachments: [image.attachment],
                edge: .leading,
                loadData: { attachment in await model.sharedImageData(entryId: attachment.id) }
            )
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.trailing, 48)
        }
    }

    private func selectableText(for message: AidenBotSessionMessage) -> String {
        message.role == .assistant ? AidenMarkdownDocument.plainText(from: message.text) : message.text
    }

    private func accessibilityTimestampValue(for message: AidenBotSessionMessage) -> String {
        guard let date = message.createdAt?.date else { return "" }
        return AidenMessageTimestamp.accessibilityLabel(for: date, calendar: calendar, locale: locale)
    }

    @ViewBuilder
    private func messageContextMenu(for message: AidenBotSessionMessage) -> some View {
        let trimmed = message.text.trimmingCharacters(in: .whitespacesAndNewlines)
        if !trimmed.isEmpty {
            Button {
                onCopyMessage(message)
            } label: {
                Label("Copy", systemImage: "doc.on.doc")
            }
            Button {
                onSelectText(selectableText(for: message))
            } label: {
                Label("Select Text", systemImage: "selection.pin.in.out")
            }
            if let onAskAbout {
                Button {
                    onAskAbout(selectableText(for: message))
                } label: {
                    Label("Ask About This", systemImage: "text.bubble")
                }
            }
        }
        let links = AidenBotTranscriptLayout.webLinks(in: message.text)
        if let firstLink = links.first {
            Divider()
            if links.count == 1 {
                AidenLinkContextMenuItems(url: firstLink)
            } else {
                ForEach(links, id: \.absoluteString) { url in
                    Menu(url.host() ?? url.absoluteString) {
                        AidenLinkContextMenuItems(url: url)
                    }
                }
            }
        }
    }

    private func settledUserRow(_ message: AidenBotSessionMessage, corners: AidenUserBubbleCorners) -> some View {
        let canCopy = !message.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        return VStack(alignment: .trailing, spacing: 2) {
            VStack(alignment: .trailing, spacing: AidenSpacing.xs) {
                if let label = message.label {
                    Label(label, systemImage: "clock")
                        .font(.caption)
                        .foregroundStyle(palette.secondary)
                }
                AidenUserBubbleWidthLayout {
                    AidenUserBubbleFoldView(accessibilityText: message.text) {
                        Text(verbatim: message.text)
                            .font(.body)
                            .foregroundStyle(palette.foreground)
                            .fixedSize(horizontal: false, vertical: true)
                            .textSelection(.enabled)
                    }
                    .padding(.horizontal, AidenSpacing.l)
                    .padding(.vertical, 11)
                    .background(palette.softFill, in: corners.shape(radius: 22))
                }
            }
            .frame(maxWidth: .infinity, alignment: .trailing)
            .contextMenu { messageContextMenu(for: message) }
            .gesture(AidenMessageTap { onTapMessage(message.id) })
            .accessibilityActions {
                if canCopy {
                    Button("Copy message") { onCopyMessage(message) }
                    Button("Select text") { onSelectText(selectableText(for: message)) }
                    if let onAskAbout {
                        Button("Ask about this") { onAskAbout(selectableText(for: message)) }
                    }
                }
            }
            .accessibilityElement(children: .contain)
            .accessibilityLabel("You")
            .accessibilityValue(accessibilityTimestampValue(for: message))

            if revealedFooterID == message.id {
                AidenBotMessageFooter(
                    isUser: true,
                    date: message.createdAt?.date,
                    canCopy: canCopy,
                    onCopy: { onCopyMessage(message) },
                    onTouch: onTouchFooter
                )
                .transition(.opacity)
            }
        }
    }

    private func settledAssistantRow(_ message: AidenBotSessionMessage) -> some View {
        let canCopy = !message.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        return VStack(alignment: .leading, spacing: AidenSpacing.xs) {
            VStack(alignment: .leading, spacing: AidenSpacing.xs) {
                AidenMarkdownView(content: message.text, isStreaming: false)
                    .foregroundStyle(palette.foreground)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .opacity(message.interrupted ? 0.78 : 1)
                if message.interrupted {
                    Label("Interrupted", systemImage: "pause.circle")
                        .aidenType(.footnote)
                        .foregroundStyle(palette.warningText)
                        .accessibilityIdentifier("bot.reply.interrupted")
                }
            }
            .contextMenu { messageContextMenu(for: message) }
            .gesture(AidenMessageTap { onTapMessage(message.id) })
            .accessibilityActions {
                if canCopy {
                    Button("Copy response") { onCopyMessage(message) }
                    Button("Select text") { onSelectText(selectableText(for: message)) }
                    if let onAskAbout {
                        Button("Ask about this") { onAskAbout(selectableText(for: message)) }
                    }
                }
            }
            .accessibilityElement(children: .contain)
            .accessibilityLabel(botName)
            .accessibilityValue(accessibilityTimestampValue(for: message))
            .accessibilityHint(message.interrupted ? "This answer was cut off" : "")

            HStack(spacing: AidenSpacing.s) {
                if canCopy {
                    AidenReplyCopyGlyph(copied: copiedMessageID == message.id) {
                        onCopyMessage(message)
                    }
                }
                if revealedFooterID == message.id, let date = message.createdAt?.date {
                    Text(AidenMessageTimestamp.label(for: date, calendar: calendar, locale: locale))
                        .font(.caption)
                        .foregroundStyle(palette.secondary)
                        .accessibilityLabel(AidenMessageTimestamp.accessibilityLabel(for: date, calendar: calendar, locale: locale))
                        .transition(.opacity)
                }
                Spacer(minLength: 0)
            }
            .contentShape(Rectangle())
            .gesture(AidenTranscriptTap(onTap: onTouchFooter))
        }
    }
}

/// Compact timestamp + copy footer shown when tapping a settled user message.
private struct AidenBotMessageFooter: View {
    @Environment(\.aidenPalette) private var palette
    @Environment(\.calendar) private var calendar
    @Environment(\.locale) private var locale
    let isUser: Bool
    let date: Date?
    let canCopy: Bool
    let onCopy: () -> Void
    let onTouch: () -> Void

    var body: some View {
        HStack(spacing: 10) {
            if isUser { Spacer(minLength: 0) }
            if let date {
                Text(AidenMessageTimestamp.label(for: date, calendar: calendar, locale: locale))
                    .accessibilityLabel(AidenMessageTimestamp.accessibilityLabel(for: date, calendar: calendar, locale: locale))
            }
            if canCopy {
                Button(action: onCopy) {
                    Image(systemName: "doc.on.doc")
                        .frame(
                            minWidth: AidenSettingsTokens.minimumHitSize,
                            minHeight: AidenSettingsTokens.minimumHitSize
                        )
                        .contentShape(Rectangle())
                }
                .padding(.vertical, -AidenSpacing.s)
                .accessibilityLabel(isUser ? "Copy message" : "Copy response")
            }
            if !isUser { Spacer(minLength: 0) }
        }
        .font(.caption)
        .foregroundStyle(palette.secondary)
        .buttonStyle(.borderless)
        .frame(minHeight: AidenMessageFooter.minimumHeight)
        .contentShape(Rectangle())
        .gesture(AidenTranscriptTap(onTap: onTouch))
    }
}

/// The status line while a Bot works (spec §12): a native activity mark and the
/// shared word, plus the elapsed time after 20 seconds. No steps, no Stop.
/// Gated on `tabPresence.isShowing && scenePhase == .active` so hidden tabs or
/// backgrounded scenes never fire periodic timer wakes, and immediately shows
/// `"Stopping…"` with a still mark the moment Stop is tapped.
struct AidenBotStatusLineView: View {
    let model: AidenBotSessionModel

    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenTabPresence) private var tabPresence
    @Environment(\.scenePhase) private var scenePhase
    @State private var announcer = AidenBotStatusAnnouncer()
    @State private var frozenNow = Date()
    @ScaledMetric(relativeTo: .subheadline) private var markSize: CGFloat = 18

    private var isLive: Bool {
        AidenTurnElapsed.shouldTickLiveTimer(
            isTabShowing: tabPresence.isShowing,
            scenePhase: scenePhase
        )
    }

    /// True when the person just tapped Stop and the stream is still reachable;
    /// yields to `"Reconnecting"` if the stream drops mid-stop so reconnect
    /// status and retry affordances are never masked.
    static func showsImmediateStopping(model: AidenBotSessionModel) -> Bool {
        (model.isStopping || model.inFlight.contains(.stop)) && !model.isStreamDown
    }

    private var isStoppingImmediately: Bool {
        Self.showsImmediateStopping(model: model)
    }

    var body: some View {
        // Whether the line shows changes with the session, not the clock.
        let shown = isStoppingImmediately || model.statusLine(nowMs: Int(Date().timeIntervalSince1970 * 1_000)) != nil
        Group {
            if isStoppingImmediately {
                stoppingRow
            } else if model.statusLineTicks {
                // The clock ticks only while the line can show and the tab/scene are active (FR-m1).
                if isLive {
                    ticking
                } else {
                    statusRow(at: frozenNow)
                }
            }
        }
        .onChange(of: isLive) { _, active in
            if !active { frozenNow = Date() }
        }
        .onChange(of: shown) { _, visible in
            // A hidden line starts afresh: its next word is announced at once.
            if !visible { announcer.reset() }
        }
    }

    private var stoppingRow: some View {
        let label = String(localized: "Stopping…")
        return HStack(spacing: AidenSpacing.s) {
            AidenActivityMark(mark: .bounce, size: markSize, active: false, color: palette.secondary)
            Text(label)
        }
        .font(.subheadline)
        .foregroundStyle(palette.secondary)
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(label)
        .accessibilityIdentifier("bot.status.stopping")
        .onAppear { announce(label) }
    }

    private var ticking: some View {
        TimelineView(.periodic(from: .now, by: 1)) { context in
            statusRow(at: context.date)
        }
    }

    @ViewBuilder
    private func statusRow(at date: Date) -> some View {
        if let line = model.statusLine(nowMs: Int(date.timeIntervalSince1970 * 1_000)) {
            let isStoppingPhase = line.display.phase == "stopping"
            let displayWord = isStoppingPhase ? String(localized: "Stopping…") : line.display.word
            HStack(spacing: AidenSpacing.s) {
                AidenActivityMark(
                    mark: line.display.mark,
                    size: markSize,
                    active: !isStoppingPhase,
                    color: palette.secondary
                )
                Text(displayWord)
                if let elapsed = line.elapsed {
                    Text("· \(elapsed)").monospacedDigit()
                }
            }
            .font(.subheadline)
            .foregroundStyle(palette.secondary)
            .frame(maxWidth: .infinity, alignment: .leading)
            // The accessible name is the word; the elapsed time is its value.
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(displayWord)
            .accessibilityValue(line.elapsed ?? "")
            .accessibilityAddTraits(.updatesFrequently)
            .onChange(of: displayWord, initial: true) { _, word in announce(word) }
        }
    }

    /// VoiceOver hears a change at most once every 2 seconds; the newest word wins.
    private func announce(_ word: String) {
        let offer = announcer.offer(word, at: Date().timeIntervalSinceReferenceDate)
        if let text = offer.announce {
            AccessibilityNotification.Announcement(text).post()
        } else if let retry = offer.retryAfter {
            Task { @MainActor in
                try? await Task.sleep(for: .seconds(retry))
                let latest: String? = isStoppingImmediately
                    ? String(localized: "Stopping…")
                    : model.statusLine(nowMs: Int(Date().timeIntervalSince1970 * 1_000))?.display.word
                if let latest {
                    announce(latest)
                }
            }
        }
    }
}

/// Revision 42 (`bot:issues`): a "Needs you" card the host raised, with up to
/// two actions. A card that offers nothing a phone can do (the Mac's own
/// settings opened it) says "Open on your computer".
struct AidenBotIssueCardView: View {
    let issue: AidenRemoteBotIssue
    let canAct: Bool
    let isBusy: Bool
    let onAct: (AidenBotIssueAction) -> Void

    @Environment(\.aidenPalette) private var palette
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?

    private var symbol: String {
        switch issue.kind {
        case .preflightFailed: "wrench.and.screwdriver"
        case .routineFailed: "clock.badge.exclamationmark"
        case .routinePaused: "pause.circle"
        case .runStalled: "hourglass"
        case .accessNeeded: "folder"
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: AidenSpacing.s) {
            HStack(alignment: .firstTextBaseline, spacing: AidenSpacing.s) {
                Image(systemName: symbol)
                    .aidenType(.footnote)
                    .foregroundStyle(palette.warningText)
                    .accessibilityHidden(true)
                Text(AidenBotSessionCopy.issueNeedsYou)
                    .aidenType(.footnote)
                    .fontWeight(.semibold)
                    .foregroundStyle(palette.secondary)
            }
            Text(issue.title)
                .aidenType(.rowTitle)
                .fontWeight(.semibold)
                .foregroundStyle(palette.foreground)
                .fixedSize(horizontal: false, vertical: true)
            if !issue.body.isEmpty {
                Text(issue.body)
                    .aidenType(.control)
                    .foregroundStyle(palette.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            actions
                .padding(.top, AidenSpacing.xs)
        }
        .padding(AidenSpacing.l)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(palette.raised, in: RoundedRectangle(cornerRadius: AidenRadius.card, style: .continuous))
        .accessibilityElement(children: .contain)
    }

    @ViewBuilder
    private var actions: some View {
        if issue.actions.isEmpty {
            // `open_settings` never crosses the wire: the rest is on the Mac.
            Text(AidenBotSessionCopy.issueOpenOnMac)
                .aidenType(.control)
                .foregroundStyle(palette.secondary)
        } else if canAct {
            ViewThatFits(in: .horizontal) {
                HStack(spacing: AidenSpacing.s) { actionButtons }
                VStack(alignment: .leading, spacing: AidenSpacing.s) { actionButtons }
            }
            .disabled(isBusy)
        } else {
            Text(AidenBotSessionCopy.finishOnMacReadOnly)
                .aidenType(.footnote)
                .foregroundStyle(palette.secondary)
        }
    }

    @ViewBuilder
    private var actionButtons: some View {
        ForEach(Array(issue.actions.enumerated()), id: \.offset) { index, action in
            let isPrimary = index == issue.actions.count - 1
            Button(AidenBotSessionModel.issueActionTitle(action)) {
                haptics?.play(isPrimary ? .selection : .soft)
                onAct(action)
            }
            .buttonStyle(AidenCapsuleButtonStyle(kind: isPrimary ? .primary : .soft))
        }
    }
}

/// `I couldn't finish that reply.`, with 1-tap Retry on the newest failed turn
/// and Switch model recovery matching Workspace run-error recovery.
struct AidenBotFailedTurnCard: View {
    let canRetry: Bool
    let isBusy: Bool
    let onRetry: () -> Void
    var onSwitchModel: (() -> Void)? = nil

    @Environment(\.aidenPalette) private var palette
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?

    var body: some View {
        VStack(alignment: .leading, spacing: AidenSpacing.m) {
            Label {
                Text(AidenBotSessionCopy.failedTurn)
                    .aidenType(.rowTitle)
                    .fontWeight(.semibold)
                    .foregroundStyle(palette.foreground)
                    .fixedSize(horizontal: false, vertical: true)
            } icon: {
                Image(systemName: "exclamationmark.circle")
                    .foregroundStyle(palette.dangerText)
                    .accessibilityHidden(true)
            }
            if canRetry || onSwitchModel != nil {
                ViewThatFits(in: .horizontal) {
                    HStack(spacing: AidenSpacing.s) { actions }
                    VStack(alignment: .leading, spacing: AidenSpacing.s) { actions }
                }
            }
        }
        .padding(AidenSpacing.l)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(palette.raised, in: RoundedRectangle(cornerRadius: AidenRadius.card, style: .continuous))
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("bot.failedTurn.card")
    }

    @ViewBuilder
    private var actions: some View {
        if canRetry {
            Button {
                haptics?.play(.selection)
                onRetry()
            } label: {
                ZStack {
                    Text(AidenBotSessionCopy.retry).opacity(isBusy ? 0 : 1)
                    if isBusy {
                        ProgressView().controlSize(.small)
                    }
                }
            }
            .buttonStyle(AidenCapsuleButtonStyle(kind: .primary))
            .disabled(isBusy)
        }
        if let onSwitchModel {
            Button("Switch model") {
                haptics?.play(.selection)
                onSwitchModel()
            }
            .buttonStyle(AidenCapsuleButtonStyle(kind: .soft))
            .disabled(isBusy)
        }
    }
}

/// `I got interrupted while working on this.` with Resume and Dismiss.
struct AidenBotInterruptedCard: View {
    let isAccessBlocked: Bool
    let isBusy: Bool
    let canAct: Bool
    let onResume: () -> Void
    let onDismiss: () -> Void
    var onReviewAccess: () -> Void = {}

    @Environment(\.aidenPalette) private var palette
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?

    var body: some View {
        VStack(alignment: .leading, spacing: AidenSpacing.m) {
            Label {
                Text(AidenBotSessionCopy.interrupted)
                    .aidenType(.rowTitle)
                    .fontWeight(.semibold)
                    .foregroundStyle(palette.foreground)
                    .fixedSize(horizontal: false, vertical: true)
            } icon: {
                Image(systemName: "pause.circle")
                    .foregroundStyle(palette.warningText)
                    .accessibilityHidden(true)
            }
            if isAccessBlocked {
                Text(AidenBotSessionCopy.accessChanged)
                    .aidenType(.footnote)
                    .foregroundStyle(palette.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            ViewThatFits(in: .horizontal) {
                HStack(spacing: AidenSpacing.s) { actions }
                VStack(alignment: .leading, spacing: AidenSpacing.s) { actions }
            }
            .disabled(isBusy || !canAct)
        }
        .padding(AidenSpacing.l)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(palette.raised, in: RoundedRectangle(cornerRadius: AidenRadius.card, style: .continuous))
        .accessibilityElement(children: .contain)
    }

    @ViewBuilder
    private var actions: some View {
        if isAccessBlocked {
            Button(AidenBotSessionCopy.reviewAccess) {
                haptics?.play(.selection)
                onReviewAccess()
            }
            .buttonStyle(AidenCapsuleButtonStyle(kind: .primary))
        } else {
            Button(AidenBotSessionCopy.resume) {
                haptics?.play(.selection)
                onResume()
            }
            .buttonStyle(AidenCapsuleButtonStyle(kind: .primary))
        }
        Button(AidenBotSessionCopy.dismiss) {
            haptics?.play(.soft)
            onDismiss()
        }
        .buttonStyle(AidenCapsuleButtonStyle(kind: .soft))
    }
}

/// Shown instead of the composer when the Bot has no AI model.
/// "Set up" opens Advanced, where the AI model is chosen; a phone that may
/// not change Bots is pointed to the Mac instead.
struct AidenBotNeedsModelCard: View {
    let botName: String
    let canSetUp: Bool
    let onSetUp: () -> Void

    @Environment(\.aidenPalette) private var palette
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?

    var body: some View {
        VStack(alignment: .leading, spacing: AidenSpacing.s) {
            Label {
                Text(AidenBotSessionCopy.needsModel)
                    .aidenType(.rowTitle)
                    .fontWeight(.semibold)
                    .foregroundStyle(palette.warningText)
            } icon: {
                Image(systemName: "cpu")
                    .foregroundStyle(palette.warningText)
                    .accessibilityHidden(true)
            }
            Text(AidenBotSessionCopy.needsModelDetail(botName: botName))
                .aidenType(.footnote)
                .foregroundStyle(palette.secondary)
                .fixedSize(horizontal: false, vertical: true)
            if canSetUp {
                Button(AidenBotSessionCopy.setUp) {
                    haptics?.play(.selection)
                    onSetUp()
                }
                .buttonStyle(AidenCapsuleButtonStyle(kind: .primary))
                .padding(.top, AidenSpacing.xs)
            } else {
                Text(AidenBotSessionCopy.needsModelHint)
                    .aidenType(.footnote)
                    .foregroundStyle(palette.secondary)
            }
        }
        .padding(AidenSpacing.l)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(palette.raised, in: RoundedRectangle(cornerRadius: AidenRadius.card, style: .continuous))
        .accessibilityElement(children: .contain)
    }
}

/// A Bot's request to connect a service. Credentials stay on the Mac.
struct AidenBotConnectCardView: View {
    let card: AidenBotConnectCard
    let canRequest: Bool
    let requestSent: Bool
    let onRequest: () -> Void

    @Environment(\.aidenPalette) private var palette
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?

    var body: some View {
        VStack(alignment: .leading, spacing: AidenSpacing.s) {
            Label {
                Text(AidenBotSessionCopy.connectTitle(card.name))
                    .aidenType(.rowTitle)
                    .fontWeight(.semibold)
                    .foregroundStyle(palette.foreground)
                    .fixedSize(horizontal: false, vertical: true)
            } icon: {
                Image(systemName: aidenBotConnectionSymbol(iconId: card.iconId))
                    .foregroundStyle(palette.secondary)
                    .accessibilityHidden(true)
            }
            Text(card.reason)
                .aidenType(.control)
                .foregroundStyle(palette.secondary)
                .fixedSize(horizontal: false, vertical: true)
            status
                .padding(.top, AidenSpacing.xs)
        }
        .padding(AidenSpacing.l)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(palette.raised, in: RoundedRectangle(cornerRadius: AidenRadius.card, style: .continuous))
        .accessibilityElement(children: .contain)
    }

    @ViewBuilder
    private var status: some View {
        switch card.status {
        case .connected:
            Text(AidenBotSessionCopy.connected)
                .aidenType(.control)
                .fontWeight(.semibold)
                .foregroundStyle(palette.successText)
        case .pending:
            if !canRequest {
                Text(AidenBotSessionCopy.finishOnMacReadOnly)
                    .aidenType(.footnote)
                    .foregroundStyle(palette.secondary)
            } else if requestSent {
                Button(AidenBotSessionCopy.checkYourMac) {}
                    .buttonStyle(AidenCapsuleButtonStyle(kind: .soft))
                    .disabled(true)
            } else {
                Button(AidenBotSessionCopy.finishOnMac) {
                    haptics?.play(.selection)
                    onRequest()
                }
                .buttonStyle(AidenCapsuleButtonStyle(kind: .primary))
            }
        case .dismissed:
            EmptyView()
        }
    }
}

// MARK: - Liquid Glass composer (revision 33 adds its +)

private enum AidenBotComposerCoordinateSpace {
    static let name = "aiden-bot-composer-coordinate-space"
}

/// The photos and files on one of the person's own messages before the Mac shows it.
struct AidenBotAttachmentChips: View {
    let attachments: [AidenAttachmentReference]
    var sentArrivalTracker: AidenSendArrivalTracker? = nil
    @Environment(\.aidenPalette) private var palette

    var body: some View {
        HStack(spacing: 6) {
            ForEach(attachments) { attachment in
                let arrivalKey = "att:\(attachment.id)"
                let animatesImage = attachment.kind == .image && (sentArrivalTracker?.shouldAnimate(arrivalKey) == true)
                Label(attachment.name, systemImage: attachment.kind == .image ? "photo" : "doc.text")
                    .font(.caption)
                    .lineLimit(1)
                    .foregroundStyle(palette.secondary)
                    .padding(.horizontal, 10)
                    .padding(.vertical, 6)
                    .background(palette.softFill, in: Capsule())
                    .aidenSentImageArrival(active: animatesImage) {
                        let tracker = sentArrivalTracker
                        Task { @MainActor in
                            try? await Task.sleep(for: .milliseconds(320))
                            tracker?.complete(arrivalKey)
                        }
                    }
            }
        }
        .accessibilityElement(children: .combine)
    }
}

/// Compact legacy shim retained only for existing composer surface layout tests;
/// durable Bot chat directly uses the shared `AidenComposerRunInputPill`.
@available(*, deprecated, renamed: "AidenComposerRunInputPill")
struct AidenBotBusyPill<ModeMenu: View>: View {
    @Environment(\.aidenPalette) private var palette
    @AidenComposerActionSize private var actionSize
    let title: String
    let actionLabel: String
    let isAvailable: Bool
    let canSubmit: Bool
    let onSubmit: () -> Void
    @ViewBuilder let modeMenu: () -> ModeMenu

    var body: some View {
        Menu {
            modeMenu()
        } label: {
            Text(title)
                .font(.subheadline.weight(.semibold))
                .padding(.horizontal, 14)
                .frame(minHeight: actionSize)
                .foregroundStyle(canSubmit ? palette.foreground : palette.secondary)
                .background(palette.softFill, in: Capsule())
        } primaryAction: {
            onSubmit()
        }
        .menuStyle(.button)
        .buttonStyle(.plain)
        .disabled(!isAvailable)
        .aidenAnimation(.fade, value: canSubmit)
        .accessibilityLabel(actionLabel)
        .accessibilityHint("Touch and hold to choose Steer or Queue")
    }
}

/// Who the coordinator counts as showing a Bot chat's machine.
private final class AidenBotChatOnScreen {}

/// Where a Bot chat's tools go. Profile, its settings, Files and Delete all read and
/// write `machine`, the chat's own.
@MainActor
struct AidenBotSessionTools {
    let coordinator: AidenRemoteCoordinator
    let machine: String
    let botID: String

    func profile(
        _ bot: AidenBotSummary,
        opensFirst: AidenBotProfilePage? = nil,
        onChanged: @escaping () -> Void,
        onDeleted: @escaping () -> Void,
        onChat: @escaping () -> Void = {},
        onVoice: (() -> Void)? = nil
    ) -> AidenBotProfileView {
        AidenBotProfileView(
            coordinator: coordinator,
            machine: machine,
            initialSummary: bot,
            onChanged: onChanged,
            onDeleted: onDeleted,
            showsDismissButton: false,
            opensFirst: opensFirst,
            onChat: onChat,
            onVoice: onVoice
        )
    }

    func settings(
        _ page: AidenBotAdvancedPage,
        onSaved: @escaping (AidenBotDetail) -> Void,
        onSaveFailed: @escaping (String) -> Void
    ) -> AidenBotAdvancedView {
        AidenBotAdvancedView(
            coordinator: coordinator,
            machine: machine,
            botID: botID,
            page: page,
            onSaved: onSaved,
            onSaveFailed: onSaveFailed
        )
    }

    func filesTools(chatID: String) -> AidenBotChatToolsModel {
        AidenBotChatToolsModel(chatID: chatID, botID: botID, machine: machine)
    }

    var canDelete: Bool {
        AidenBotDeletion.isAvailable(coordinator: coordinator, machine: machine)
    }

    func delete() async throws {
        try await AidenBotDeletion.deleteListed(botID: botID, coordinator: coordinator, machine: machine)
    }
}
