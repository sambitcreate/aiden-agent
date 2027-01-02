import PhotosUI
import SwiftUI

/// Saves Profile's identity edits (R15). Each edit already shows on the page; it
/// goes to the Mac after the ones before it, on the newest revision, waiting
/// briefly for a connection. A lost answer is settled by re-reading the Bot, so
/// a retry never repeats a change the Mac saved; anything else hands back the
/// Mac's Bot (when it could be read) for the page to roll back to, with an error.
@MainActor
final class AidenBotIdentitySaver {
    enum Outcome: Equatable {
        case saved(AidenBotDetail)
        case failed(authoritative: AidenBotDetail?)
    }

    static let failedMessage = "That change wasn’t saved. Please try again."

    private(set) var inFlight = 0
    private var revision: String?
    private var lane: Task<Void, Never>?
    private let send: AidenBotMainActorCall<@MainActor (AidenBotIdentityPatch, String) async throws -> AidenBotDetail>
    private let refresh: AidenBotMainActorCall<@MainActor () async throws -> AidenBotDetail>
    private let waitForConnection: (@MainActor (Duration) async -> Bool)?
    private let connectionHold: Duration
    private let requestLimit: Duration

    init(
        send: @escaping @MainActor (AidenBotIdentityPatch, String) async throws -> AidenBotDetail,
        refresh: @escaping @MainActor () async throws -> AidenBotDetail,
        waitForConnection: (@MainActor (Duration) async -> Bool)? = nil,
        connectionHold: Duration = .seconds(8),
        requestLimit: Duration = .seconds(12)
    ) {
        self.send = AidenBotMainActorCall(send)
        self.refresh = AidenBotMainActorCall(refresh)
        self.waitForConnection = waitForConnection
        self.connectionHold = connectionHold
        self.requestLimit = requestLimit
    }

    /// The Bot as last read. A read never moves the revision under a save in flight.
    func adopt(_ detail: AidenBotDetail) {
        if inFlight == 0 { revision = detail.revision }
    }

    /// Waits for the saves already asked for, then says the revision they left.
    func settled() async -> String? {
        await lane?.value
        return revision
    }

    func save(_ patch: AidenBotIdentityPatch) async -> Outcome {
        inFlight += 1
        defer { inFlight -= 1 }
        let previous = lane
        let job = Task { @MainActor [weak self] () -> Outcome in
            await previous?.value
            guard let self else { return .failed(authoritative: nil) }
            return await self.run(patch)
        }
        lane = Task { _ = await job.value }
        return await job.value
    }

    private func run(_ patch: AidenBotIdentityPatch) async -> Outcome {
        do {
            if let waitForConnection, await waitForConnection(connectionHold) == false {
                throw URLError(.notConnectedToInternet)
            }
            guard let revision else { throw URLError(.resourceUnavailable) }
            let send = send
            let detail = try await aidenBotWithin(requestLimit) { try await send.call(patch, revision) }
            self.revision = detail.revision
            return .saved(detail)
        } catch {
            let refresh = refresh
            guard let fresh = try? await aidenBotWithin(requestLimit, { try await refresh.call() }) else {
                return .failed(authoritative: nil)
            }
            revision = fresh.revision
            return patch.isSatisfied(by: fresh) ? .saved(fresh) : .failed(authoritative: fresh)
        }
    }
}

extension AidenBotIdentityPatch {
    /// The Bot already holds every field this patch sets.
    func isSatisfied(by detail: AidenBotDetail) -> Bool {
        (name == nil || name == detail.name)
            && (purpose == nil || purpose == detail.purpose)
            && (instructions == nil || instructions == detail.instructions)
            && (avatar == nil || avatar == detail.avatar.semantic)
            && (chatActivity == nil || chatActivity == detail.chatActivity)
            && (botMessaging?.receive == nil || botMessaging?.receive == detail.botMessaging?.receive)
            && (botMessaging?.send == nil || botMessaging?.send == detail.botMessaging?.send)
    }
}

/// A Bot's profile, pushed from its chat: its face, name and what it's for;
/// Chat, Voice and Pause one tap away; then a line for each thing it has and
/// does. Everything about the Bot itself is behind Edit.
struct AidenBotProfileView: View {
    @Bindable var coordinator: AidenRemoteCoordinator
    /// The Bot's own machine, which Profile reads and writes; nil follows the selected one.
    let machine: String?
    let initialSummary: AidenBotSummary
    var onChanged: () -> Void = { }
    /// Called after the Bot is deleted, so the caller can leave its chat.
    var onDeleted: () -> Void = { }
    var showsDismissButton = true
    /// A page to go straight to once it is ready: Memory from the chat's
    /// "Saved to memory", or whichever a Bots row's menu named.
    var opensFirst: AidenBotProfilePage?
    /// The Chat tile; without it the tile goes back to where the page came from.
    var onChat: (() -> Void)?
    /// The Voice tile, shown only when the caller can start dictation in the
    /// Bot's chat.
    var onVoice: (() -> Void)?

    @Environment(\.dismiss) private var dismiss
    @Environment(\.aidenPalette) private var palette
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?
    /// The Mac's Bot, with the edits it hasn't answered on top.
    @State private var identity = AidenPendingEdits<AidenBotIdentityEdit>()
    @State private var capturedContext: AidenRemoteRequestContext?
    @State private var loading = AidenBotProfileLoadMachine()
    @State private var mutationError: String?
    @State private var saver: AidenBotIdentitySaver?
    @State private var isDeleting = false
    /// Revision 37.
    @State private var pausing = AidenBotPauseMachine()
    /// Revision 71: the Bot list's time for this Bot, read again on a pull to
    /// refresh, since the Bot's detail never carries it.
    @State private var refreshedLastActive: Date?
    @State private var nameText = ""
    @State private var subtitleText = ""
    @State private var avatarModel: AidenBotGeneratedAvatarModel?
    @State private var photoItem: PhotosPickerItem?
    @State private var isShowingImagePlayground = false
    @State private var isConfirmingImagePlaygroundPrivacy = false
    @State private var isConfirmingPhotoRemoval = false
    @State private var isConfirmingDelete = false
    @State private var route = AidenBotProfileRouteMachine()
    @State private var allowedModel: AidenBotAllowedModel?
    @State private var memoryModel: AidenBotMemoryModel?
    @State private var routines: AidenBotRoutinesModel?
    /// What the Mac offers this Bot, which names its AI model; nil until read.
    @State private var catalog: AidenBotCapabilityCatalog?
    @State private var catalogRead = 0
    /// The Edit field being typed in; a read of the Bot leaves its text alone.
    @State private var editingField: AidenBotProfileField?
    /// The hero has scrolled up under the bar, which then shows its background.
    @State private var headerScrolledAway = false
    @State private var headerHeight: CGFloat = 0
    /// The pairing this page last started over for.
    @State private var startedPairing: AidenBotCustomAccessSessionIdentity.Pairing?

    private var botID: String { initialSummary.id }
    private var detail: AidenBotDetail? { identity.shown }

    private var sessionIdentity: AidenBotCustomAccessSessionIdentity {
        AidenBotCustomAccessSessionIdentity(coordinator: coordinator, machine: machine)
    }

    /// Edits apply at once, cached or fresh, connected or not (R15); each waits
    /// briefly for the Mac and rolls back with an error if it doesn't reach it.
    private var canWrite: Bool {
        capturedContext.map(coordinator.holds) == true
            && saver != nil
            && coordinator.botInstallation(on: machine)?.canWriteBots == true
            && !isDeleting
    }

    private var canDelete: Bool {
        AidenBotDeletion.isAvailable(coordinator: coordinator, machine: machine) && detail != nil && !isDeleting
    }

    /// Revision 37: Pause and Resume, when the Mac serves `bot:handoffs` to
    /// this phone and reports the Bot's session state.
    private var canPause: Bool { offersPause && !pausing.isChanging }

    /// The Pause button stays put while a change is on its way.
    private var offersPause: Bool {
        canWrite && detail?.sessionState != nil
            && coordinator.botServer(on: machine)?.supportsBotHandoffs == true
    }

    private var shownPaused: Bool { pausing.shown ?? detail?.paused ?? false }

    var body: some View {
        stacked
        .interactiveDismissDisabled(isDeleting || avatarModel?.isBusy == true)
        // A new pairing starts over; a connection coming up only re-reads, keeping edits.
        // The task also starts again when the page above it is rebuilt (the
        // chat re-reads the Bot after a save), which must not wipe an edit.
        .task(id: sessionIdentity.pairing) {
            let expectedSession = sessionIdentity
            if startedPairing == nil { route = AidenBotProfileRouteMachine(opensFirst: opensFirst) }
            if startedPairing != expectedSession.pairing {
                startedPairing = expectedSession.pairing
                reset(for: expectedSession)
            }
            readRoutines()
            await load(for: expectedSession)
        }
        .onChange(of: coordinator.botInstallation(on: machine)?.deviceCapabilities) { _, _ in
            dropAllowed()
            Task { await load(for: sessionIdentity) }
        }
        .onChange(of: coordinator.botInstallation(on: machine)?.serverCapabilities) { _, _ in
            dropAllowed()
            readRoutines()
            Task { await load(for: sessionIdentity) }
        }
        .onChange(of: coordinator.botConnectionState(on: machine) == .connected) { _, connected in
            guard connected, detail != nil else { return }
            let expectedSession = sessionIdentity
            readRoutines()
            Task { await load(for: expectedSession) }
        }
        .task(id: avatarModel?.sessionIdentity) {
            await avatarModel?.sessionDidChangeAndRefresh()
        }
        // Another pairing's Bot isn't this one: a sheet closes, a pushed page goes back.
        .onChange(of: sessionIdentity.pairing) { oldValue, newValue in
            if capturedContext != nil, oldValue != newValue { dismiss() }
        }
        .onChange(of: photoItem) { _, item in
            guard let item else { return }
            photoItem = nil
            Task { await ingestPhoto(item) }
        }
        .confirmationDialog(
            "Create with Apple Intelligence",
            isPresented: $isConfirmingImagePlaygroundPrivacy,
            titleVisibility: .visible
        ) {
            Button("Open Image Playground") { isShowingImagePlayground = true }
            Button("Cancel", role: .cancel) { }
        } message: {
            Text(AidenBotImagePlaygroundCopy.privacyNote)
        }
        .aidenBotImagePlaygroundSheet(
            isPresented: $isShowingImagePlayground,
            identity: .init(name: detail?.name ?? initialSummary.name, purpose: detail?.purpose ?? "")
        ) { copiedURL in
            Task { await avatarModel?.ingestCopiedCandidate(at: copiedURL) }
        } onCopyFailed: {
            mutationError = AidenBotImagePlaygroundFallbackReason.candidateCopyFailed.message
        }
        .aidenBotDeleteConfirmation(
            isPresented: $isConfirmingDelete,
            botName: detail?.name ?? initialSummary.name
        ) {
            deleteBot()
        }
        .confirmationDialog("Remove photo?", isPresented: $isConfirmingPhotoRemoval, titleVisibility: .visible) {
            Button("Remove Photo", role: .destructive) {
                Task { await avatarModel?.revertToSemanticAvatar() }
            }
            Button("Cancel", role: .cancel) { }
        } message: {
            Text("The Bot goes back to its character.")
        }
        .alert(
            "Something Went Wrong",
            isPresented: Binding(
                get: { mutationError != nil },
                set: { if !$0 { mutationError = nil } }
            )
        ) {
            Button("OK", role: .cancel) { mutationError = nil }
        } message: {
            Text(mutationError ?? "Please try again.")
        }
    }

    /// In a sheet the page brings its own stack; pushed, it joins the caller's.
    @ViewBuilder
    private var stacked: some View {
        if showsDismissButton {
            NavigationStack { page }
        } else {
            page
        }
    }

    private var page: some View {
        content
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    if showsDismissButton {
                        ToolbarItem(placement: .cancellationAction) {
                            Button("Done") { dismiss() }
                                .aidenBotBarButton()
                                .disabled(isDeleting)
                        }
                    }
                    if detail != nil {
                        ToolbarItem(placement: .primaryAction) {
                            Button("Edit") { open(.edit) }
                                .disabled(isDeleting)
                                .aidenBotBarButton()
                                .accessibilityLabel("Edit Bot")
                        }
                    }
                }
                .navigationDestination(item: Binding(
                    get: { route.page },
                    set: { _ = route.handle($0.map { .opened($0) } ?? .closed) }
                ), destination: destination)
    }

    @ViewBuilder
    private func destination(_ page: AidenBotProfilePage) -> some View {
        switch page {
        case .routines:
            if let routines {
                AidenBotRoutinesPage(
                    coordinator: coordinator, model: routines, botName: detail?.name ?? initialSummary.name,
                    showsRoutines: servesRoutines, canWrite: canWrite
                )
            }
        case .allowed:
            if let allowedModel { AidenBotAllowedView(model: allowedModel, botName: detail?.name ?? "Bot", canWrite: canWrite) }
        case .memory:
            if let memoryModel {
                AidenBotMemoryView(model: memoryModel, canWrite: canWrite)
            }
        case .edit:
            if let detail { editPage(detail) }
        }
    }

    @ViewBuilder
    private var content: some View {
        if let detail {
            glance(detail)
        } else if loading.isCold {
            AidenBotProfileSkeletonView(reduceMotion: reduceMotion)
        } else {
            AidenPlainNotice("Couldn’t Load Bot", message: loading.failure ?? "Connect to your computer, then try again.") {
                Button("Try Again") {
                    let expectedSession = sessionIdentity
                    Task { await load(for: expectedSession) }
                }
                .buttonStyle(AidenCapsuleButtonStyle(kind: .soft))
            }
            .frame(maxHeight: .infinity)
            .background(AidenSettingsTokens.pageBackground(palette).ignoresSafeArea())
        }
    }

    // MARK: Glance

    private func glance(_ detail: AidenBotDetail) -> some View {
        let botColor = detail.avatar.semantic.recipe.color
        let wash = AidenBotTint.wash(botColor, palette: palette, isDark: colorScheme == .dark)
        let page = AidenSettingsTokens.pageBackground(palette)
        return ScrollView {
            VStack(spacing: 0) {
                VStack(spacing: AidenSpacing.xl) {
                    header(detail)
                    actions
                }
                .padding(.horizontal, AidenSpacing.l)
                .padding(.top, AidenSpacing.s)
                .padding(.bottom, AidenSpacing.xl)
                .frame(maxWidth: AidenSettingsTokens.readableWidth)
                .frame(maxWidth: .infinity)
                .background {
                    AidenBotTintWash(color: botColor)
                        .ignoresSafeArea(edges: .top)
                }
                // The wash carries on above the hero, behind the bar and into
                // any pull-down, and scrolls away with it.
                .background(alignment: .top) {
                    wash
                        .frame(height: 800)
                        .offset(y: -800)
                        .aidenAnimation(.change, value: botColor)
                        .accessibilityHidden(true)
                }
                .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { headerHeight = $0 }

                VStack(spacing: AidenSpacing.xl) {
                    if loading.isOffline {
                        Text("Offline — showing saved details")
                            .aidenType(.footnote)
                            .foregroundStyle(palette.secondary)
                    }
                    AidenBotProfileCards(
                        coordinator: coordinator,
                        machine: machine,
                        detail: detail,
                        routines: routines,
                        memory: memoryModel,
                        allowed: aidenBotAllowedSupported(coordinator.botInstallation(on: machine)) ? allowedModel : nil,
                        open: open
                    )
                }
                .padding(.horizontal, AidenSpacing.l)
                .padding(.bottom, AidenSpacing.xxl)
                .frame(maxWidth: AidenSettingsTokens.readableWidth)
                .frame(maxWidth: .infinity)
            }
        }
        // Over the hero the bar is clear on the wash; once the hero has
        // scrolled away the bar takes its background back, so rows never
        // run under bare buttons.
        .onScrollGeometryChange(for: Bool.self) { geometry in
            headerHeight > 0 && geometry.contentOffset.y + geometry.contentInsets.top > headerHeight - 44
        } action: { _, scrolledAway in
            headerScrolledAway = scrolledAway
        }
        .background(page.ignoresSafeArea())
        .toolbarBackgroundVisibility(headerScrolledAway ? .visible : .hidden, for: .navigationBar)
        .refreshable {
            let expectedSession = sessionIdentity
            readRoutines()
            await load(for: expectedSession)
            await refreshLastActive(for: expectedSession)
        }
    }

    private func header(_ detail: AidenBotDetail) -> some View {
        let paused = shownPaused
        let state: AidenBotSessionStateKind? = paused
            ? .paused
            : (detail.sessionState == .paused ? .idle : detail.sessionState)
        return AidenBotProfileHeader(
            avatar: detail.avatar.semantic,
            name: detail.name,
            purpose: detail.purpose,
            stateLine: AidenBotProfileGlance.stateLine(
                sessionState: state,
                paused: paused,
                // Revision 71 (`bot:last-active`) on the Bot list; a summary
                // made from a detail, or an older Mac, has none and the line
                // leaves the time out.
                lastActive: shownSummary.lastActiveAt,
                now: Date()
            ),
            state: state == .running ? .thinking : nil,
            drawsWash: false
        ) { size in
            AnyView(AidenBotCanonicalAvatarView(
                coordinator: coordinator,
                machine: machine,
                botID: detail.id,
                avatar: detail.avatar,
                name: detail.name,
                size: size,
                isDecorative: true,
                state: state == .running ? .thinking : nil
            ))
        }
    }

    /// Side by side, or one under the other when the words need the width.
    private var actions: some View {
        let offered = AidenBotProfileGlance.actions(offersVoice: onVoice != nil, canPause: offersPause, paused: shownPaused)
        let layout = dynamicTypeSize.isAccessibilitySize
            ? AnyLayout(VStackLayout(spacing: AidenSpacing.s))
            : AnyLayout(HStackLayout(spacing: AidenSpacing.s))
        return layout {
            // By place, so Pause turns into Resume where it is.
            ForEach(Array(offered.enumerated()), id: \.offset) { _, action in
                Button { perform(action) } label: {
                    Label {
                        Text(action.title).contentTransition(.opacity)
                    } icon: {
                        Image(systemName: action.symbol).contentTransition(.symbolEffect(.replace))
                    }
                }
                .buttonStyle(AidenCapsuleButtonStyle(kind: .soft, fullWidth: true))
            }
        }
    }

    private func perform(_ action: AidenBotProfileGlance.Action) {
        switch action {
        case .chat: if let onChat { onChat() } else { dismiss() }
        case .voice: onVoice?()
        case .pause, .resume: Task { await setPaused(action == .pause) }
        }
    }

    // MARK: Edit

    private func editPage(_ detail: AidenBotDetail) -> some View {
        AidenBotEditView(
            coordinator: coordinator,
            machine: machine,
            detail: detail,
            confirmed: identity.confirmed,
            catalog: catalog,
            name: $nameText,
            subtitle: $subtitleText,
            editing: $editingField,
            avatarModel: avatarModel,
            canWrite: canWrite,
            canDelete: canDelete,
            actions: AidenBotEditActions(
                commit: { field in Task { await commit(field) } },
                choose: { next in Task { await saveCharacter(next) } },
                saveInstructions: startInstructionsSave,
                adopt: { updated in
                    apply(updated)
                    onChanged()
                },
                report: { mutationError = $0 },
                settle: { await saver?.settled() },
                delete: { isConfirmingDelete = true }
            )
        ) {
            photoCard(detail)
        }
    }

    private func photoCard(_ detail: AidenBotDetail) -> some View {
        AidenBotImagePlaygroundSupportReader { canGenerate in
            AidenGroupedCard {
                PhotosPicker(selection: $photoItem, matching: .images, photoLibrary: .shared()) {
                    AidenSettingsRow(title: "Choose photo")
                }
                .buttonStyle(AidenSettingsRowButtonStyle())
                if canGenerate {
                    AidenSettingsRow(title: "Create with Apple Intelligence", action: { isConfirmingImagePlaygroundPrivacy = true })
                }
                if detail.avatar.asset != nil {
                    AidenSettingsRow(title: "Remove photo", action: { isConfirmingPhotoRemoval = true })
                }
            }
        }
    }

    // MARK: Loading

    @MainActor
    private func reset(for expectedSession: AidenBotCustomAccessSessionIdentity) {
        guard sessionIdentity == expectedSession else { return }
        run(loading.handle(.startedOver))
        identity = AidenPendingEdits()
        capturedContext = nil
        mutationError = nil
        saver = nil
        allowedModel?.invalidate()
        allowedModel = nil
        memoryModel = nil
        routines = nil
        _ = route.handle(.startedOver)
        editingField = nil
        headerScrolledAway = false
        headerHeight = 0
        catalog = nil
        _ = pausing.handle(.startedOver)
        avatarModel?.clearForDismissal()
        avatarModel = nil
    }

    /// The Mac's Bot, newly read or saved. Edits it hasn't answered stay on
    /// top, and one answered since the read went out is newer than the read.
    @MainActor
    private func apply(_ bot: AidenBotDetail, readAt mark: AidenPendingEdits<AidenBotIdentityEdit>.ReadMark? = nil) {
        guard identity.adopt(bot, readAt: mark ?? identity.readMark) else { return }
        saver?.adopt(bot)
        _ = pausing.handle(.botRead)
        showIdentity()
    }

    /// Text being typed is left alone.
    private func showIdentity() {
        guard let detail else { return }
        if editingField != .name, nameText != detail.name { nameText = detail.name }
        if editingField != .subtitle, subtitleText != detail.purpose { subtitleText = detail.purpose }
        memoryModel?.rename(detail.name)
    }

    private func dropAllowed() {
        allowedModel?.invalidate()
        allowedModel = nil
        _ = route.handle(.lost(.allowed))
    }

    private func open(_ page: AidenBotProfilePage) { _ = route.handle(.opened(page)) }

    private var servesRoutines: Bool {
        AidenBotHostFeature.isAdvertised(AidenBotHostFeature.routines, by: coordinator.botFeatures(on: machine))
    }

    /// The Routines line, its count and its page, only on a Mac that has any.
    private func readRoutines() {
        guard servesRoutines || coordinator.botServer(on: machine)?.supportsBotRoutineModels == true else { return }
        let model = routines ?? AidenBotRoutinesModel(coordinator: coordinator, machine: machine, botID: botID)
        routines = model
        if servesRoutines { Task { await model.load() } }
    }

    private func run(_ effects: [AidenBotProfileLoadMachine.Effect]) {
        for case .read(let token) in effects {
            let session = sessionIdentity
            Task { await read(token, for: session) }
        }
    }

    /// Profile → Memory, only on a Mac that serves `bot-memory-v1`.
    @MainActor
    private func prepareMemory(context: AidenRemoteRequestContext, botName: String) async {
        guard memoryModel == nil,
              AidenBotHostFeature.isAdvertised(AidenBotHostFeature.memory, by: coordinator.botFeatures(on: machine)),
              let client = try? coordinator.remoteClient(for: context) else { return }
        let model = AidenBotMemoryModel(
            botID: botID,
            botName: botName,
            transport: client,
            cacheScope: (instanceId: context.instanceId, deviceId: context.deviceId),
            readSnapshotCache: coordinator.readSnapshotCache
        )
        memoryModel = model
        _ = route.handle(.ready(.memory))
        await model.load()
    }

    /// The saver for this pairing, made once the page has a Bot to edit.
    @MainActor
    private func prepareSaver(context: AidenRemoteRequestContext) {
        guard saver == nil else { return }
        let botID = botID
        saver = AidenBotIdentitySaver(
            send: { patch, revision in
                try await coordinator.remoteClient(for: context).updateBotIdentity(id: botID, revision: revision, patch: patch)
            },
            refresh: { try await coordinator.remoteClient(for: context).bot(id: botID) },
            waitForConnection: { hold in await coordinator.waitForBotConnection(on: machine, hold: hold) }
        )
        if let confirmed = identity.confirmed { saver?.adopt(confirmed) }
    }

    /// The summary the header reads: the one the profile opened with, last
    /// active no earlier than a pull to refresh found.
    private var shownSummary: AidenBotSummary {
        initialSummary.lastActive(atLeast: refreshedLastActive)
    }

    /// Reads the Bot list again for when this Bot was last active, only from
    /// a Mac that sends it (`bot:last-active`). A failed read keeps the time.
    private func refreshLastActive(for expectedSession: AidenBotCustomAccessSessionIdentity) async {
        guard coordinator.botInstallation(on: machine)?.deviceCapabilities.contains(.botLastActive) == true,
              let context = try? coordinator.botContext(on: machine) else { return }
        do {
            let list = try await coordinator.remoteClient(for: context).bots()
            guard sessionIdentity.pairing == expectedSession.pairing, coordinator.holds(context) else { return }
            refreshedLastActive = AidenBotProfileGlance.lastActive(shown: shownSummary, refreshed: list)
        } catch {
            _ = await coordinator.handleCredentialRevocation(error, context: context)
        }
    }

    private func load(for expectedSession: AidenBotCustomAccessSessionIdentity) async {
        // An edit on its way keeps what the page shows until the Mac answers it.
        guard sessionIdentity.pairing == expectedSession.pairing else { return }
        for case .read(let token) in loading.handle(.asked(isSaving: saver?.inFlight ?? 0 > 0)) {
            await read(token, for: expectedSession)
        }
    }

    @MainActor
    private func read(_ token: AidenBotProfileLoadMachine.Token, for expectedSession: AidenBotCustomAccessSessionIdentity) async {
        var requestContext: AidenRemoteRequestContext?
        do {
            let context = try coordinator.botContext(on: machine)
            requestContext = context
            guard isCurrentLoad(token, session: expectedSession, context: context) else { return stop(token) }
            if detail == nil,
               let cached = await AidenBotCache.shared.load(instanceId: context.instanceId, deviceId: context.deviceId),
               let cachedDetail = cached.details.first(where: { $0.id == botID }),
               isCurrentLoad(token, session: expectedSession, context: context) {
                apply(cachedDetail)
                // What it can use shows from the same save, even if the Mac can't be reached.
                if catalog == nil { catalog = cached.catalog(forBotID: botID) }
                // The saved details are editable at once; edits wait for the Mac (R15).
                capturedContext = context
                prepareSaver(context: context)
                run(loading.handle(.savedCopyShown(token)))
            }
            let mark = identity.readMark
            let loaded = try await coordinator.remoteClient(for: context).bot(id: botID)
            guard isCurrentLoad(token, session: expectedSession, context: context),
                  loaded.id == botID, !Task.isCancelled else { return stop(token) }
            guard saver?.inFlight ?? 0 == 0 else {
                run(loading.handle(.overtaken(token)))
                return
            }
            apply(loaded, readAt: mark)
            capturedContext = context
            prepareSaver(context: context)
            run(loading.handle(.loaded(token)))
            _ = route.handle(.ready(.edit))
            if aidenBotAllowedSupported(coordinator.botInstallation(on: machine)) {
                if allowedModel == nil, let client = try? coordinator.remoteClient(for: context) {
                    let grants = coordinator.botInstallation(on: machine)?.deviceCapabilities
                    let offered = coordinator.botInstallation(on: machine)?.serverCapabilities
                    allowedModel = AidenBotAllowedModel(botID: botID, transport: client, isCurrent: {
                        coordinator.holds(context) && aidenBotAllowedSupported(coordinator.botInstallation(on: machine)) && coordinator.botInstallation(on: machine)?.deviceCapabilities == grants && coordinator.botInstallation(on: machine)?.serverCapabilities == offered
                    })
                }
                Task { await allowedModel?.load() }
            } else { dropAllowed() }
            Task { await loadCatalog(context: context, session: expectedSession) }
            if memoryModel == nil {
                Task { await prepareMemory(context: context, botName: loaded.name) }
            } else {
                Task { await memoryModel?.load() }
            }
            if avatarModel == nil {
                avatarModel = AidenBotGeneratedAvatarModel(coordinator: coordinator, machine: machine, botID: botID) { updated in
                    apply(updated)
                    onChanged()
                }
            }
            _ = await coordinator.withRetainedInstallationData(for: context) {
                _ = try? await AidenBotCache.shared.upsertDetailAndStore(
                    loaded,
                    instanceId: context.instanceId,
                    deviceId: context.deviceId
                )
            }
        } catch {
            if error is CancellationError || Task.isCancelled { return stop(token) }
            if let context = requestContext,
               await coordinator.handleCredentialRevocation(error, context: context) { return stop(token) }
            guard sessionIdentity.pairing == expectedSession.pairing else { return stop(token) }
            // Saved details stay editable offline; with none, there is nothing to edit.
            if loading.isCurrent(token), detail == nil { capturedContext = nil }
            run(loading.handle(.failed(token, error.localizedDescription)))
        }
    }

    private func stop(_ token: AidenBotProfileLoadMachine.Token) { run(loading.handle(.stopped(token))) }

    /// Edit names the AI model from the Mac's catalog for this Bot: the saved one at once,
    /// then the Mac's. A read that lands after a newer one is dropped.
    @MainActor
    private func loadCatalog(
        context: AidenRemoteRequestContext,
        session: AidenBotCustomAccessSessionIdentity
    ) async {
        catalogRead &+= 1
        let read = catalogRead
        func isCurrent() -> Bool {
            catalogRead == read && sessionIdentity.pairing == session.pairing && coordinator.holds(context)
        }
        if catalog == nil,
           let cached = await AidenBotCache.shared.load(instanceId: context.instanceId, deviceId: context.deviceId)?
               .catalog(forBotID: botID),
           isCurrent() {
            catalog = cached
        }
        guard let loaded = try? await coordinator.remoteClient(for: context).botCapabilityCatalog(botId: botID),
              isCurrent() else { return }
        catalog = loaded
    }

    @MainActor
    private func isCurrentLoad(
        _ token: AidenBotProfileLoadMachine.Token,
        session: AidenBotCustomAccessSessionIdentity,
        context: AidenRemoteRequestContext
    ) -> Bool {
        loading.isCurrent(token) && sessionIdentity.pairing == session.pairing && coordinator.holds(context)
    }

    // MARK: Saving

    @MainActor
    private func commit(_ field: AidenBotProfileField) async {
        guard let detail else { return }
        let next: String
        let patch: AidenBotIdentityPatch?
        switch field {
        case .name:
            next = nameText.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !next.isEmpty else {
                nameText = detail.name
                return
            }
            patch = next == detail.name ? nil : try? AidenBotIdentityPatch(name: next)
        case .subtitle:
            next = subtitleText.trimmingCharacters(in: .whitespacesAndNewlines)
            patch = next == detail.purpose ? nil : try? AidenBotIdentityPatch(purpose: next)
        }
        guard let patch else { return }
        _ = await saveIdentity(patch)
    }

    @MainActor
    private func saveCharacter(_ next: AidenBotCharacterDraft) async {
        guard let detail, let patch = try? next.identityPatch(comparedTo: detail) else { return }
        _ = await saveIdentity(patch)
    }

    /// The editor closes at once and the change goes out (R15). Returns why it
    /// can't be saved, for the editor to show, or nil once it is on its way.
    @MainActor
    private func startInstructionsSave(_ text: String) -> String? {
        guard let detail else { return AidenBotIdentitySaver.failedMessage }
        let next = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard next != detail.instructions else { return nil }
        guard !next.isEmpty else { return "Instructions can’t be empty." }
        guard let patch = try? AidenBotIdentityPatch(instructions: next) else { return "Those instructions are too long." }
        Task { _ = await saveIdentity(patch) }
        return nil
    }

    /// Shows one identity change and sends it. One that fails is taken out
    /// again, with an error, and leaves the edits after it alone.
    @MainActor
    private func saveIdentity(_ patch: AidenBotIdentityPatch) async -> Bool {
        guard canWrite, let context = capturedContext, coordinator.holds(context), let saver else { return false }
        let id = identity.enqueue(AidenBotIdentityEdit(patch: patch))
        showIdentity()
        let outcome = await saver.save(patch)
        defer { if saver.inFlight == 0 { run(loading.handle(.savesEnded)) } }
        guard coordinator.holds(context) else { return false }
        switch outcome {
        case let .saved(updated):
            guard updated.id == botID else {
                identity.fail(id)
                showIdentity()
                return false
            }
            identity.succeed(id, with: updated)
            _ = pausing.handle(.botRead)
            showIdentity()
            _ = await coordinator.withRetainedInstallationData(for: context) {
                _ = try? await AidenBotCache.shared.upsertDetailAndStore(
                    updated,
                    instanceId: context.instanceId,
                    deviceId: context.deviceId
                )
            }
            onChanged()
            return true
        case let .failed(authoritative):
            if let authoritative { identity.adopt(authoritative, readAt: identity.readMark) }
            identity.fail(id)
            showIdentity()
            haptics?.play(.error)
            mutationError = AidenBotIdentitySaver.failedMessage
            return false
        }
    }

    @MainActor
    private func ingestPhoto(_ item: PhotosPickerItem) async {
        guard let avatarModel else { return }
        do {
            guard let data = try await item.loadTransferable(type: Data.self) else { return }
            await avatarModel.ingestCopiedCandidate(data: data)
        } catch {
            mutationError = "That photo couldn’t be opened. Try another one."
        }
    }

    /// Pauses or resumes this Bot on the Mac, then re-reads it so the page
    /// shows what the Mac now says. A change that may have arrived keeps its key.
    @MainActor
    private func setPaused(_ pause: Bool) async {
        guard canPause, let context = capturedContext, let detail else { return }
        haptics?.play(pause ? .actionStopped : .actionStarted)
        // Shown at once; the Mac's answer, or a failure, settles it.
        let effects = withAidenMotion(.choose, reduceMotion: reduceMotion) {
            pausing.handle(.asked(pause: pause, key: UUID()))
        }
        for case .send(let attempt) in effects {
            do {
                let client = try coordinator.remoteClient(for: context)
                let botID = botID
                _ = try await aidenBotWithin(.seconds(12)) { () async throws -> AidenBotSessionStateView in
                    if attempt.pause { return try await client.pauseBot(botId: botID, idempotencyKey: attempt.key) }
                    return try await client.unpauseBot(botId: botID, idempotencyKey: attempt.key)
                }
                guard coordinator.holds(context) else { return }
                _ = pausing.handle(.accepted(attempt.key))
                onChanged()
                await load(for: sessionIdentity)
            } catch is CancellationError {
                _ = pausing.handle(.failed(attempt.key, mayHaveArrived: true))
            } catch {
                _ = withAidenMotion(.choose, reduceMotion: reduceMotion) {
                    pausing.handle(.failed(attempt.key, mayHaveArrived: aidenBotSessionFailureIsAmbiguous(error)))
                }
                if await coordinator.handleCredentialRevocation(error, context: context) { return }
                guard coordinator.holds(context) else { return }
                haptics?.play(.error)
                mutationError = pause
                    ? "\(detail.name) wasn’t paused. Please try again."
                    : "\(detail.name) wasn’t resumed. Please try again."
            }
        }
    }

    /// Deletes at once (R15): the page closes and the Bot leaves the list
    /// while the delete goes to its Mac. A refusal brings the Bot back and
    /// the app-wide alert says so, wherever the person has landed.
    @MainActor
    private func deleteBot() {
        guard canDelete, let detail else { return }
        let botID = detail.id
        let revision = detail.revision
        haptics?.play(.firm)
        isDeleting = true
        coordinator.deleteBotInBackground(
            botID: botID,
            name: detail.name,
            machine: machine,
            operation: { [coordinator, machine] in
                try await AidenBotDeletion.delete(botID: botID, revision: revision, coordinator: coordinator, machine: machine)
            },
            then: { [onChanged] _ in
                isDeleting = false
                onChanged()
            }
        )
        onDeleted()
        if showsDismissButton { dismiss() }
    }
}

/// Full-screen instructions editor. Back without saving discards.
struct AidenBotInstructionsEditorView: View {
    let initialText: String
    let canSave: Bool
    /// Starts the save and returns nil, or says why it can't be saved.
    let onSave: (String) -> String?

    @Environment(\.dismiss) private var dismiss
    @Environment(\.aidenPalette) private var palette
    @State private var text: String
    @State private var problem: String?

    init(initialText: String, canSave: Bool, onSave: @escaping (String) -> String?) {
        self.initialText = initialText
        self.canSave = canSave
        self.onSave = onSave
        _text = State(initialValue: initialText)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: AidenSpacing.s) {
            TextEditor(text: $text)
                .aidenType(.rowTitle)
                .foregroundStyle(palette.foreground)
                .scrollContentBackground(.hidden)
                .padding(AidenSpacing.m)
                .frame(minHeight: 220, alignment: .top)
                .background(AidenSettingsTokens.cardFill(palette), in: RoundedRectangle(cornerRadius: AidenRadius.card, style: .continuous))
                .accessibilityLabel("Instructions")
            if let problem {
                Text(verbatim: problem)
                    .aidenType(.footnote)
                    .foregroundStyle(palette.dangerText)
                    .padding(.horizontal, AidenSettingsTokens.captionHPadding)
            }
        }
        .padding(.horizontal, AidenSpacing.l)
        .padding(.vertical, AidenSpacing.s)
        .frame(maxHeight: .infinity, alignment: .top)
        .background(AidenSettingsTokens.pageBackground(palette).ignoresSafeArea())
        .navigationTitle("Instructions")
        .navigationBarTitleDisplayMode(.inline)
        .aidenHaptic(.error, trigger: problem)
        .onChange(of: text) { _, _ in problem = nil }
        .toolbar {
            ToolbarItem(placement: .confirmationAction) {
                // Saves as it closes; a failure comes back on the Profile (R15).
                Button("Save") {
                    if let reason = onSave(text) {
                        problem = reason
                    } else {
                        dismiss()
                    }
                }
                .aidenBotBarButton()
                .disabled(!canSave || text == initialText)
            }
        }
    }
}
