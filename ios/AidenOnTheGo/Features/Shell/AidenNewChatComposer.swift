import PhotosUI
import SwiftUI
import UniformTypeIdentifiers

/// The composer every new chat starts from: one line at rest, and a card with
/// its computer, folder and model once it's being written in. Home keeps it at
/// the bottom of the list; the New chat sheet keeps it open.
struct AidenNewChatComposer: View {
    let flow: AidenNewWorkChatFlow
    let model: AidenNewChatComposerModel
    let picker: AidenNewWorkPicker
    /// The New chat sheet's composer is never the one-line field.
    var staysOpen = false
    /// The list to open over it at once, when the chat needs a place first.
    var opensOn: AidenNewChatPlaceList?
    /// Revision 72: with it, an empty field at rest offers a Live call in
    /// Send's place while the picked computer is connected and offers one.
    var liveVoice: AidenRemoteCoordinator? = nil
    var isDrawerOpen = false
    /// Something opened from the composer is up or closing, so the dock stays
    /// away until the keyboard is back.
    var onSuppressTabBarChange: ((Bool) -> Void)? = nil

    /// What the composer has opened over itself.
    private enum Presented: Equatable {
        case place(AidenNewChatPlaceList), model, photos, camera, files
    }

    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @Environment(\.verticalSizeClass) private var verticalSizeClass
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.aidenTabPresence) private var tabPresence
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?
    @AidenComposerActionSize private var actionSize
    @State private var focus = AidenNewChatFocusMachine()
    @State private var returning = AidenTaskSlot<UUID>()
    @State private var presented: Presented?
    @State private var photos: [PhotosPickerItem] = []
    @StateObject private var camera = AidenAttachmentCameraController()
    @State private var live = AidenLiveVoiceLauncher()

    private var session: AidenComposerSession { model.session }
    private var isOpen: Bool { staysOpen || (focus.isOpen && hasMachine) }
    private var hasMachine: Bool { !picker.machines.isEmpty }
    private var instanceId: String? { picker.target?.instanceId }
    private var isExpanded: Bool { hasMachine && (isOpen || session.isRecording) }

    var body: some View {
        let liveTarget = liveVoice.flatMap { AidenLiveVoiceTarget.picked(by: picker, in: $0) }
        let folder = model.sendFolder(on: instanceId, using: flow)
        // A phone on its side has no height over the keyboard for the pills.
        let isShort = verticalSizeClass == .compact
        let layout = isShort
            ? AnyLayout(HStackLayout(alignment: .bottom, spacing: AidenSpacing.s))
            : AnyLayout(VStackLayout(alignment: .leading, spacing: AidenSpacing.s))
        layout {
            if isOpen {
                AidenNewChatPlacePills(flow: flow, model: model, picker: picker, isColumn: isShort) { present(.place($0)) }
                    .frame(maxWidth: isShort ? 220 : nil, alignment: .trailing)
                    .transition(reduceMotion ? .opacity : .opacity.combined(with: .offset(y: AidenSpacing.xxl)))
            }
            card(liveTarget)
        }
        .aidenLiveVoiceCover(live)
        .task(id: liveTarget) {
            if let liveVoice { live.openDemoOnLaunch(liveTarget, coordinator: liveVoice) }
        }
        .task(id: isOpen ? folder.map { "\(instanceId ?? ""):\($0.id)" } : nil) {
            if isOpen { await model.worktrees.load(for: folder, on: instanceId, using: flow) }
        }
        .onChange(of: isOpen ? flow.connectedMachine(instanceId) : nil, initial: true) { _, _ in
            guard isOpen else { return }
            model.prepare(using: flow)
            model.agent?.look(at: picker.target)
        }
        .onChange(of: session.text) { model.textChanged() }
        .onChange(of: picker.machines.map(\.id)) { model.aim(picker) }
        .onAppear {
            model.aim(picker)
            tell(.appeared)
            if let opensOn { present(.place(opensOn)) } else if staysOpen { session.raiseKeyboard() }
            onSuppressTabBarChange?(focus.holdsDockAway)
        }
        .onDisappear {
            tell(.disappeared)
            endAbandonedHold()
            onSuppressTabBarChange?(false)
        }
        .onChange(of: isDrawerOpen, initial: true) { _, isOpen in tell(isOpen ? .drawerOpened : .drawerClosed) }
        .onChange(of: focus.holdsDockAway) { _, holds in onSuppressTabBarChange?(holds) }
        // A finger can't let go of a button that's gone, or of a phone that
        // left the app: either ends the hold, and keeps what was said.
        .onChange(of: scenePhase) { _, phase in
            if phase != .active { endAbandonedHold() }
        }
        .aidenHaptic(.error, trigger: model.givenBack == 0 ? nil : model.givenBack)
        .modifier(presentations)
    }

    // MARK: The card

    private func card(_ liveTarget: AidenLiveVoiceTarget?) -> some View {
        VStack(alignment: .leading, spacing: AidenSpacing.s) {
            lines
            if !model.files.isEmpty {
                AidenComposerAttachmentStrip(
                    pendingAttachments: model.files.ready.map(\.card),
                    stagingStore: model.files.staging,
                    loadImageData: { _ in nil },
                    onRemovePending: { card in UUID(uuidString: card.id).map(model.files.remove) },
                    onCancelStaging: { model.files.remove($0) }
                )
                .padding(.horizontal, AidenSpacing.xs)
                .transition(.opacity)
            }
            AidenNewChatCardLayout(
                isOpen: isOpen,
                givesModelItsOwnLine: dynamicTypeSize.isAccessibilitySize && verticalSizeClass != .compact
            ) {
                field
                add
                    .modifier(AidenOpenOnly(isOpen: isOpen))
                modelPill
                    .modifier(AidenOpenOnly(isOpen: isOpen))
                mic
                primary(liveTarget)
            }
            .background {
                // The card's empty places are part of the field.
                Color.clear
                    .contentShape(Rectangle())
                    .onTapGesture { session.raiseKeyboard() }
                    .accessibilityHidden(true)
            }
        }
        .padding(AidenSpacing.xs + 2)
        .aidenComposerGlass()
        .aidenAnimation(.change, value: model.files.isEmpty)
        .aidenAnimation(.change, value: model.agent?.chat?.owner.instanceId)
        // A container of its own, so the status and notice keep their own
        // identifiers instead of taking this one.
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("home.composer")
    }

    private var field: some View {
        TextField(
            "Ask anything…",
            text: Binding(
                get: { session.text },
                // While dictation writes the field, typing waits for it.
                set: { if !session.isVoiceBusy { session.text = $0 } }
            ),
            // The largest sizes have no room for it beside the buttons.
            prompt: Text(isOpen || !dynamicTypeSize.isAccessibilitySize ? "Ask anything…" : "Ask…")
                .foregroundStyle(palette.secondary),
            axis: .vertical
        )
        .aidenType(.rowTitle)
        .foregroundStyle(palette.foreground)
        .lineLimit(1...(isOpen ? 6 : 3))
        .background(AidenComposerFieldReach(request: session.keyboardRequest) { hasFocus in
            tell(hasFocus ? .focused : .unfocused)
        })
        .padding(.horizontal, AidenSpacing.m)
        .padding(.vertical, AidenSpacing.s)
    }

    /// VoiceOver finds a menu even when it's hidden, so at rest only its glyph
    /// is there to slide into place.
    private var add: some View {
        ZStack {
            if isOpen { addMenu } else { addGlyph }
        }
        .geometryGroup()
    }

    private var addGlyph: some View {
        Image(systemName: "plus")
            .aidenComposerRoundGlyph(size: actionSize, fill: palette.softFill, reach: AidenNewChatCardLayout.reach)
            .foregroundStyle(palette.foreground)
    }

    private var addMenu: some View {
        let seesPhotos = model.agent?.chat?.acceptsImageAttachments ?? true
        return Menu {
            Section {
                Button("Photos", systemImage: "photo.on.rectangle") { present(.photos) }
                Button("Camera", systemImage: "camera") { present(.camera) }
            } header: {
                if !seesPhotos { Text("This model can’t see photos") }
            }
            .disabled(!seesPhotos)
            Button("Files", systemImage: "folder") { present(.files) }
        } label: {
            addGlyph
        }
        .buttonStyle(.plain)
        .disabled(!model.files.canAdd)
        .opacity(model.files.canAdd ? 1 : 0.4)
        .accessibilityLabel("Add photos and files")
        .accessibilityIdentifier("home.composer.add")
    }

    @ViewBuilder
    private var modelPill: some View {
        ZStack(alignment: .leading) {
            if let chat = model.agent?.chat {
                AidenNewChatModelPill(chat: chat, isPresented: Binding(
                    get: { presented == .model },
                    set: { if $0 { present(.model) } else { closed(.model) } }
                ))
                .transition(.opacity)
            }
        }
    }

    // MARK: Voice and Send

    private var mic: some View {
        ZStack {
            if session.isRecording {
                AidenAudioLevelMeter(levels: session.audioLevels, maxHeight: 20)
                    .frame(height: actionSize)
                    .padding(.horizontal, AidenSpacing.xs)
                    .transition(.opacity)
            } else {
                Button(action: dictate) {
                    Image(systemName: "mic")
                        .aidenComposerRoundGlyph(
                            size: actionSize, fill: palette.softFill.opacity(isOpen ? 1 : 0),
                            reach: AidenNewChatCardLayout.reach
                        )
                }
                .buttonStyle(AidenPressStyle())
                .foregroundStyle(palette.foreground)
                .disabled(!hasMachine || session.isVoiceBusy)
                .accessibilityLabel("Dictate")
                .accessibilityHint("Turns what you say into text in the field.")
                .transition(.opacity)
            }
        }
        .aidenAnimation(.fade, value: session.isRecording)
    }

    /// At rest with nothing typed it starts a live call or a voice chat. Once
    /// the card is open it is Send, faint until there's something to send. One
    /// button all along, so its glyph and fill change where they stand.
    private func primary(_ liveTarget: AidenLiveVoiceTarget?) -> some View {
        let live = !isOpen && !model.hasContent && !session.isRecording
            ? liveTarget.map(AidenLiveVoiceLauncher.idleAction) : nil
        return AidenComposerPrimaryAction(
            state: .resolve(
                hasText: model.hasContent,
                canSend: canSend,
                isRunning: false,
                canStop: false,
                voiceAvailable: !isOpen && hasMachine,
                isRecording: session.isRecording
            ),
            onSend: send,
            onTalkTap: {
                if live != nil, let liveTarget, let liveVoice {
                    self.live.open(liveTarget, coordinator: liveVoice)
                } else {
                    talkTapped()
                }
            },
            onHoldBegan: { Task { await session.beginHoldToTalk() } },
            onHoldEnded: { Task { await session.endHoldToTalk() } },
            onDictate: dictate,
            sendLabel: String(localized: "Start chat"),
            talkLabel: live?.label ?? String(localized: "New voice chat"),
            talkHint: live?.hint ?? String(localized: "Starts a chat you talk to."),
            reach: isOpen ? AidenNewChatCardLayout.reach : 0
        )
        // Its glyph changes while the card grows, so it has to travel with it.
        .geometryGroup()
        .accessibilityIdentifier(live?.identifier ?? "home.composer.send")
    }

    /// Only "no computer to ask" and a file still being read hold Send; a
    /// computer still connecting never does.
    private var canSend: Bool {
        model.hasContent && hasMachine && !model.files.isReading && !(staysOpen && model.pendingSends > 0)
    }

    private func send() {
        // Dictation ends before Send reads the words, so nothing lands after it.
        session.stopVoice()
        if model.send(using: flow) { haptics?.play(.actionStarted) }
    }

    private func dictate() {
        guard !session.isVoiceBusy else { return }
        Task { await session.toggleVoice() }
    }

    private func talkTapped() {
        if session.isRecording {
            Task { await session.toggleVoice() }
        } else if !session.isVoiceBusy {
            AidenForegroundIntentRouter.shared.submit(homeAction: .newChatVoice)
        }
    }

    private func endAbandonedHold() {
        guard session.isHoldingToTalk else { return }
        Task { await session.endHoldToTalk() }
    }

    // MARK: What it says

    @ViewBuilder
    private var lines: some View {
        let notice = model.notice ?? model.status
        let problem = model.files.problem ?? (session.isRecording ? nil : session.voiceErrorMessage)
        // With no other computer to pick, the page has said this one is away;
        // here it waits until the field is in use.
        let refusal = isOpen || instanceId.map(picker.canPick(otherThan:)) == true ? picker.refusalMessage : nil
        if refusal != nil || notice != nil || problem != nil {
            VStack(alignment: .leading, spacing: AidenSpacing.xs) {
                if let refusal { line(refusal) }
                if model.readyChat != nil, let notice {
                    Button(action: model.openReadyChat) {
                        line(notice).frame(minHeight: AidenSettingsTokens.minimumHitSize, alignment: .leading)
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(AidenPressStyle(scale: 1))
                    .accessibilityHint("Opens the chat.")
                    .accessibilityIdentifier("home.composer.ready")
                } else if let notice {
                    line(notice)
                        .accessibilityIdentifier(model.notice != nil ? "home.composer.notice" : "home.composer.status")
                }
                if let problem { line(problem) }
            }
            .padding(.horizontal, AidenSpacing.m)
            .padding(.top, AidenSpacing.s)
            .transition(.opacity)
        }
    }

    private func line(_ text: String) -> some View {
        Text(verbatim: text)
            .aidenType(.footnote)
            .foregroundStyle(palette.secondary)
            .multilineTextAlignment(.leading)
            .fixedSize(horizontal: false, vertical: true)
    }

    // MARK: Opening and coming back

    private func tell(_ event: AidenNewChatFocusMachine.Event) {
        var next = focus
        let effects = next.handle(event)
        withAidenMotion(.change, reduceMotion: reduceMotion) { focus = next }
        for effect in effects {
            switch effect {
            case .raiseKeyboard:
                session.raiseKeyboard()
                let attempt = UUID()
                returning.start(attempt) {
                    try? await Task.sleep(for: .milliseconds(600))
                    guard !Task.isCancelled, returning.finish(attempt) else { return }
                    tell(.keyboardStayedAway)
                }
            case .stopWaiting:
                returning.cancel()
            }
        }
    }

    private func present(_ next: Presented) {
        tell(.opened)
        presented = next
    }

    /// Each presentation reports its own end, so one replacing another isn't
    /// taken for the composer coming back.
    private func closed(_ ended: Presented) {
        guard presented == ended else { return }
        presented = nil
        tell(.closed(canReturn: (staysOpen || tabPresence.isShowing) && !isDrawerOpen))
    }

    private var presentations: some ViewModifier {
        AidenNewChatPresentations(
            place: Binding(
                get: { if case .place(let list) = presented { list } else { nil } },
                set: { _ in }
            ),
            placeClosed: { if let presented, case .place = presented { closed(presented) } },
            showsPhotos: isPresenting(.photos),
            photos: $photos,
            room: model.files.room,
            showsCamera: isPresenting(.camera),
            camera: camera,
            showsFiles: isPresenting(.files),
            fileTypes: fileTypes,
            onPick: model.files.add
        ) { list in
            AidenNewChatPlaceSheet(list: list, flow: flow, model: model, picker: picker)
        }
    }

    private func isPresenting(_ which: Presented) -> Binding<Bool> {
        Binding(get: { presented == which }, set: { if !$0 { closed(which) } })
    }

    private var fileTypes: [UTType] {
        let text: [UTType] = [.plainText, .sourceCode, .json, .xml, .commaSeparatedText]
        return model.agent?.chat?.acceptsImageAttachments == false ? text : [.image] + text
    }
}

/// There whether the composer is open or not, so it can slide with the rest,
/// but only usable while it is open.
private struct AidenOpenOnly: ViewModifier {
    let isOpen: Bool

    func body(content: Content) -> some View {
        content
            .opacity(isOpen ? 1 : 0)
            .allowsHitTesting(isOpen)
            .accessibilityHidden(!isOpen)
    }
}

private extension View {
    /// A composer control's glyph on its circle, at the size of Send.
    func aidenComposerRoundGlyph(size: CGFloat, fill: Color, reach: CGFloat) -> some View {
        font(.title3)
            .dynamicTypeSize(...AidenComposerLayout.largestGlyphSize)
            .frame(width: size, height: size)
            .background(fill, in: Circle().inset(by: reach))
            .contentShape(Circle())
    }
}

/// Places the same five controls as one line at rest and as a card when open,
/// so opening slides each to its new place instead of swapping it for another:
/// the field, +, the model, the mic, then Send.
struct AidenNewChatCardLayout: Layout {
    var isOpen: Bool
    /// The largest text sizes leave no room for the model beside the buttons.
    var givesModelItsOwnLine = false
    private let gap: CGFloat = AidenSpacing.s

    /// How far each control's target goes past the circle or pill it draws
    /// once the card is open. Touching targets leave the circles `gap` apart.
    static let reach: CGFloat = AidenSpacing.xs

    private struct Frames {
        var size: CGSize
        var frames: [CGRect]
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        arrange(width: proposal.width ?? 320, subviews).size
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        for (subview, frame) in zip(subviews, arrange(width: bounds.width, subviews).frames) {
            subview.place(
                at: CGPoint(x: bounds.minX + frame.minX, y: bounds.minY + frame.minY),
                proposal: ProposedViewSize(frame.size)
            )
        }
    }

    private func arrange(width: CGFloat, _ subviews: Subviews) -> Frames {
        guard subviews.count == 5 else { return Frames(size: .zero, frames: []) }
        let (field, add, model, mic, send) = (subviews[0], subviews[1], subviews[2], subviews[3], subviews[4])
        let addSize = add.sizeThatFits(.unspecified)
        let micSize = mic.sizeThatFits(.unspecified)
        let sendSize = send.sizeThatFits(.unspecified)
        let across = isOpen ? gap - 2 * Self.reach : gap
        let down = gap - Self.reach
        let trailing = micSize.width + across + sendSize.width
        let fieldWidth = isOpen ? width : max(0, width - trailing - gap)
        let fieldHeight = field.sizeThatFits(ProposedViewSize(width: fieldWidth, height: nil)).height
        let modelRoom = givesModelItsOwnLine ? width : max(0, width - addSize.width - trailing - 2 * across)
        let modelFit = model.sizeThatFits(ProposedViewSize(width: modelRoom, height: nil))
        let modelSize = CGSize(width: min(modelFit.width, modelRoom), height: modelFit.height)

        let rowHeight = max(addSize.height, micSize.height, sendSize.height)
        let modelLine = givesModelItsOwnLine && modelSize.width > 0 ? modelSize.height + across : 0
        let height = isOpen ? fieldHeight + down + modelLine + rowHeight : max(fieldHeight, rowHeight)
        // Beside one large line they share its middle; under several, the last line.
        let slack = height - rowHeight
        let rowTop = isOpen || slack > rowHeight / 2 ? slack : slack / 2
        let sendX = width - sendSize.width
        return Frames(size: CGSize(width: width, height: height), frames: [
            CGRect(x: 0, y: isOpen ? 0 : (height - fieldHeight) / 2, width: fieldWidth, height: fieldHeight),
            CGRect(x: 0, y: rowTop, width: addSize.width, height: addSize.height),
            CGRect(
                x: givesModelItsOwnLine ? 0 : addSize.width + across,
                y: givesModelItsOwnLine ? rowTop - modelLine : rowTop + (rowHeight - modelSize.height) / 2,
                width: modelSize.width,
                height: modelSize.height
            ),
            CGRect(x: sendX - across - micSize.width, y: rowTop, width: micSize.width, height: micSize.height),
            CGRect(x: sendX, y: rowTop, width: sendSize.width, height: sendSize.height),
        ])
    }
}

/// The sheets and pickers a new-chat composer opens.
private struct AidenNewChatPresentations<Place: View>: ViewModifier {
    @Binding var place: AidenNewChatPlaceList?
    let placeClosed: () -> Void
    @Binding var showsPhotos: Bool
    @Binding var photos: [PhotosPickerItem]
    let room: Int
    @Binding var showsCamera: Bool
    let camera: AidenAttachmentCameraController
    @Binding var showsFiles: Bool
    let fileTypes: [UTType]
    let onPick: ([AidenAttachmentStageItem]) -> Void
    @ViewBuilder let placeSheet: (AidenNewChatPlaceList) -> Place

    @State private var shownPlace: AidenNewChatPlaceList?

    func body(content: Content) -> some View {
        content
            .onChange(of: place) { _, place in if let place { shownPlace = place } }
            .sheet(item: $shownPlace, onDismiss: placeClosed) { placeSheet($0) }
            .photosPicker(
                isPresented: $showsPhotos, selection: $photos, maxSelectionCount: max(1, room), matching: .images
            )
            .onChange(of: photos) { _, picked in
                guard !picked.isEmpty else { return }
                photos = []
                onPick(picked.map(AidenAttachmentStageItem.pickedPhoto))
            }
            .fullScreenCover(isPresented: $showsCamera) {
                AidenAttachmentCameraPanel(controller: camera, onBack: { showsCamera = false }) { data in
                    onPick([.cameraCapture(data)])
                    showsCamera = false
                }
                .ignoresSafeArea()
            }
            .fileImporter(
                isPresented: $showsFiles, allowedContentTypes: fileTypes, allowsMultipleSelection: true
            ) { result in
                if let urls = try? result.get() { onPick(urls.map(AidenAttachmentStageItem.fileURL)) }
            }
    }
}

private extension AidenAttachmentStageItem {
    static func pickedPhoto(_ photo: PhotosPickerItem) -> Self {
        let name = "Photo.jpg"
        return Self(kind: .image, displayName: name) { _, onPreview in
            guard let data = try await photo.loadTransferable(type: Data.self) else {
                throw CocoaError(.fileReadUnknown)
            }
            if let preview = await AidenPickedPhotoItemLoader.makeThumbnailAsync(from: data) { onPreview(preview) }
            return try await AidenAttachmentPreparation.imageUploadAsync(data: data, name: name)
        }
    }
}
