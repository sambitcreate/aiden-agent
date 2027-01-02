import SwiftUI
import UIKit
import UniformTypeIdentifiers

/// The structure both conversations share: a transcript that scrolls under one
/// bottom dock. `safeAreaBar` reaches the transcript as an adjusted content
/// inset, the way `aidenOnComposerInsetChange` reads it, and gives the dock's
/// edge the system's scroll edge effect.
struct AidenTranscriptScaffold<Transcript: View>: View {
    private let dock: AidenChatDock
    private let transcript: Transcript
    /// Off where a title capsule says the machine on its own status line.
    private let showsMachineSubtitle: Bool

    @Environment(\.aidenConversationMachine) private var machine

    init(dock: AidenChatDock, showsMachineSubtitle: Bool = true, @ViewBuilder transcript: () -> Transcript) {
        self.dock = dock
        self.showsMachineSubtitle = showsMachineSubtitle
        self.transcript = transcript()
    }

    var body: some View {
        transcript
            .aidenComposerSoftScrollEdge()
            .safeAreaBar(edge: .bottom, spacing: 0) { dock }
            // Always applied: wrapping it in an `if` would rebuild the transcript
            // when a second machine is paired. An empty subtitle draws nothing.
            .navigationSubtitle(showsMachineSubtitle ? (machine ?? "") : "")
    }
}

/// A transcript's rows, then the row a follow scrolls to. That row stays out of
/// the lazy stack. As the stack's last child on iOS 26.5, with the keyboard up, it
/// makes the stack drop the rows below the reader from its height once it scrolls
/// out of reach. The offset then lands past the rows and the screen stays empty.
struct AidenTranscriptRowStack<Rows: View>: View {
    private let spacing: CGFloat
    private let bottomAnchorID: String
    private let rows: Rows
    /// Which tool-step groups the reader has opened, held above the rows so a
    /// row the lazy stack rebuilds keeps its choice.
    @State private var toolGroupExpansion: AidenToolStepGroupExpansion

    /// `onGroupToggle` runs when the reader opens or closes a tool-step group.
    /// It is read once, when the stack first appears, so it should capture
    /// objects that live as long as the screen does.
    init(
        spacing: CGFloat,
        bottomAnchorID: String,
        onGroupToggle: (() -> Void)? = nil,
        @ViewBuilder rows: () -> Rows
    ) {
        self.spacing = spacing
        self.bottomAnchorID = bottomAnchorID
        self.rows = rows()
        _toolGroupExpansion = State(initialValue: AidenToolStepGroupExpansion(onToggle: onGroupToggle))
    }

    var body: some View {
        VStack(alignment: .leading, spacing: spacing) {
            LazyVStack(alignment: .leading, spacing: spacing) { rows }
            Color.clear.frame(height: 1).id(bottomAnchorID)
        }
        .environment(\.aidenToolGroupExpansion, toolGroupExpansion)
    }
}

enum AidenSessionAction: Hashable, Identifiable {
    case rename, fork, readAloud, profile, files, memory, edit, delete

    var id: Self { self }

    var systemImage: String {
        switch self {
        case .rename, .edit: "pencil"
        case .fork: "arrow.triangle.branch"
        case .readAloud: "speaker.wave.2"
        case .profile: "person.crop.circle"
        case .files: "folder"
        case .memory: AidenBotMemorySymbol.name
        case .delete: "trash"
        }
    }
}

/// What a conversation offers from its toolbar. There's no Context % until a
/// host supplies one, and no Mute, since no per-chat data exists.
struct AidenSessionSheetConfig: Equatable {
    var sheetTitle: String
    var actions: [AidenSessionAction]
    /// Listed but not available right now.
    var unavailable: Set<AidenSessionAction> = []
    var isReadingAloud = false

    func title(for action: AidenSessionAction) -> String {
        switch action {
        case .rename: String(localized: "Rename")
        case .fork: String(localized: "Fork")
        case .readAloud: isReadingAloud ? String(localized: "Stop reading aloud") : String(localized: "Read response aloud")
        case .profile: String(localized: "Profile")
        case .files: String(localized: "Files")
        case .memory: String(localized: "Memory")
        case .edit: String(localized: "Edit")
        case .delete: String(localized: "Delete")
        }
    }

    /// `canRename`, `canFork` and `canReadAloud` say what works right now. The
    /// three stay listed either way, so the sheet doesn't change with each run.
    static func chat(
        title: String,
        canRename: Bool,
        canFork: Bool,
        canReadAloud: Bool,
        isReadingAloud: Bool,
        hasFiles: Bool
    ) -> Self {
        var unavailable = Set<AidenSessionAction>()
        if !canRename { unavailable.insert(.rename) }
        if !canFork { unavailable.insert(.fork) }
        if !canReadAloud, !isReadingAloud { unavailable.insert(.readAloud) }
        return Self(
            sheetTitle: title,
            actions: [.rename, .fork, .readAloud] + (hasFiles ? [.files] : []),
            unavailable: unavailable,
            isReadingAloud: isReadingAloud
        )
    }

    /// A Bot chat opened as a chat: the Bot owns its name and has no forks.
    static func botChat(
        title: String,
        hasFiles: Bool,
        canDelete: Bool,
        canReadAloud: Bool,
        isReadingAloud: Bool
    ) -> Self {
        Self(
            sheetTitle: title,
            actions: [.readAloud, .profile] + (hasFiles ? [.files] : []) + (canDelete ? [.delete] : []),
            unavailable: canReadAloud || isReadingAloud ? [] : [.readAloud],
            isReadingAloud: isReadingAloud
        )
    }

    static func bot(
        title: String,
        hasFiles: Bool,
        hasMemory: Bool,
        canDelete: Bool,
        isDeleting: Bool
    ) -> Self {
        Self(
            sheetTitle: title,
            actions: [.profile] + (hasFiles ? [.files] : []) + (hasMemory ? [.memory] : [])
                + [.edit] + (canDelete ? [.delete] : []),
            unavailable: isDeleting ? [.delete] : []
        )
    }
}

struct AidenSessionActions {
    let perform: (AidenSessionAction) -> Void

    init(perform: @escaping (AidenSessionAction) -> Void) {
        self.perform = perform
    }
}

/// The conversation's own actions as native menu items, shared by Workspace
/// chats' title capsule `Menu`. Keeps unavailable actions listed and disabled.
struct AidenSessionMenuContent: View {
    let config: AidenSessionSheetConfig
    let actions: AidenSessionActions

    var body: some View {
        ForEach(config.actions) { action in
            Button(role: action == .delete ? .destructive : nil) {
                actions.perform(action)
            } label: {
                Label(config.title(for: action), systemImage: action.systemImage)
            }
            .disabled(config.unavailable.contains(action))
        }
    }
}

/// Content-height clamping for `AidenSessionSheet` detents so sheets fit their
/// actions cleanly over Liquid Glass without awkward empty half-sheet space.
enum AidenSessionSheetLayout {
    static let minimumDetentHeight: CGFloat = 180
    static let maximumDetentHeight: CGFloat = 560
    static let defaultEstimatedRowHeight: CGFloat = 48
    static let listVerticalInsets: CGFloat = 32

    static func fittedHeight(contentHeight: CGFloat, chromeHeight: CGFloat) -> CGFloat {
        let raw = contentHeight + chromeHeight
        guard raw.isFinite, raw > 0 else { return minimumDetentHeight }
        return min(maximumDetentHeight, max(minimumDetentHeight, ceil(raw)))
    }

    static func estimatedHeight(
        actionCount: Int,
        rowHeight: CGFloat = defaultEstimatedRowHeight,
        chromeHeight: CGFloat
    ) -> CGFloat {
        let rowsHeight = CGFloat(max(1, actionCount)) * rowHeight + listVerticalInsets
        return fittedHeight(contentHeight: rowsHeight, chromeHeight: chromeHeight)
    }
}

/// The conversation's own actions, behind one toolbar button.
struct AidenSessionSheet: View {
    @Environment(\.dismiss) private var dismiss
    @Environment(\.accessibilityReduceTransparency) private var reduceTransparency
    @ScaledMetric(relativeTo: .headline) private var chromeHeight: CGFloat = 72
    @ScaledMetric(relativeTo: .body) private var estimatedRowHeight: CGFloat = AidenSessionSheetLayout.defaultEstimatedRowHeight
    @State private var measuredContentHeight: CGFloat = 0
    private let config: AidenSessionSheetConfig
    private let actions: AidenSessionActions

    init(config: AidenSessionSheetConfig, actions: AidenSessionActions) {
        self.config = config
        self.actions = actions
    }

    private var fittedDetentHeight: CGFloat {
        if measuredContentHeight > 0 {
            return AidenSessionSheetLayout.fittedHeight(
                contentHeight: measuredContentHeight,
                chromeHeight: chromeHeight
            )
        }
        return AidenSessionSheetLayout.estimatedHeight(
            actionCount: config.actions.count,
            rowHeight: estimatedRowHeight,
            chromeHeight: chromeHeight
        )
    }

    var body: some View {
        NavigationStack {
            List(config.actions) { action in
                Button(role: action == .delete ? .destructive : nil) {
                    actions.perform(action)
                    dismiss()
                } label: {
                    Label(config.title(for: action), systemImage: action.systemImage)
                }
                .disabled(config.unavailable.contains(action))
                // A disabled row keeps the primary colour, which reads as live text.
                .opacity(config.unavailable.contains(action) ? 0.5 : 1)
            }
            .scrollContentBackground(reduceTransparency ? .automatic : .hidden)
            .scrollBounceBehavior(.basedOnSize)
            .onScrollGeometryChange(for: CGFloat.self) { geometry in
                geometry.contentSize.height
            } action: { _, height in
                if height > 0, abs(height - measuredContentHeight) > 0.5 {
                    measuredContentHeight = height
                }
            }
            .navigationTitle(config.sheetTitle)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Done") { dismiss() }
                }
            }
        }
        .presentationDetents([.height(fittedDetentHeight), .large])
        .presentationDragIndicator(.visible)
    }
}

// MARK: - Shared Attachment Overlay & Focus Restore

/// Pure focus-restore coordinator for `AidenAttachmentOverlayModifier`.
/// Captures whether the composer was focused before `putAwayKeyboard()` and
/// decides when to restore focus once the picker (and any nested file importer)
/// finishes via cancel or commit.
struct AidenAttachmentFocusRestoreState: Equatable, Sendable {
    private(set) var wasFocusedBeforeOverlay = false
    private(set) var isAwaitingFileImporter = false

    mutating func overlayWillPresent(wasFocused: Bool) {
        if !wasFocusedBeforeOverlay && !isAwaitingFileImporter {
            wasFocusedBeforeOverlay = wasFocused
        }
    }

    mutating func fileImporterWillPresent() {
        isAwaitingFileImporter = true
    }

    mutating func overlayDismissed(restoresFocus: Bool) -> Bool {
        guard !isAwaitingFileImporter else { return false }
        let shouldRestore = restoresFocus && wasFocusedBeforeOverlay
        wasFocusedBeforeOverlay = false
        return shouldRestore
    }

    mutating func fileImporterFinished(restoresFocus: Bool, overlayStillPresented: Bool) -> Bool {
        isAwaitingFileImporter = false
        guard !overlayStillPresented else { return false }
        let shouldRestore = restoresFocus && wasFocusedBeforeOverlay
        wasFocusedBeforeOverlay = false
        return shouldRestore
    }

    mutating func reset() {
        wasFocusedBeforeOverlay = false
        isAwaitingFileImporter = false
    }
}

/// Reusable overlay modifier shared by Workspace and Bot conversations for the
/// floating attachment picker, quick-photo strip, coordinate-space preference
/// wiring, system file importer, and focus restoration across open/cancel/commit.
struct AidenAttachmentOverlayModifier: ViewModifier {
    @Bindable var picker: AidenAttachmentPickerState
    let session: AidenComposerSession
    let coordinateSpaceName: String
    let attachmentCapacity: Int
    let canChoosePhotos: Bool
    var isBotChat: Bool = false
    let isBusy: Bool
    let allowedContentTypes: [UTType]
    var attachmentMenuRestoresFocus: Bool = true
    /// Optional focus probe (defaults to inspecting whether an editable text
    /// input in the active window is currently first responder).
    var isComposerFocused: (() -> Bool)? = nil
    var onUnavailableBotPhotos: () -> Void = {}
    let onCaptureCameraPhoto: (Data) -> Void
    let onCommitPhotos: () -> Void
    var onPickQuickPhoto: ((AidenQuickPhotoSelection) -> Void)? = nil
    let onImportFiles: ([URL]) -> Void
    var onFileImportError: ((Error) -> Void)? = nil

    @State private var attachmentButtonCenter: CGPoint?
    @State private var composerTopY: CGFloat?
    @State private var isFileImporterPresented = false
    @State private var focusRestore = AidenAttachmentFocusRestoreState()

    func body(content: Content) -> some View {
        ZStack(alignment: .bottom) {
            content
            AidenAttachmentPickerOverlay(
                picker: picker,
                attachmentCapacity: attachmentCapacity,
                canChoosePhotos: canChoosePhotos,
                isBotChat: isBotChat,
                isBusy: isBusy,
                attachmentButtonCenter: attachmentButtonCenter,
                composerTopY: composerTopY,
                onUnavailableBotPhotos: onUnavailableBotPhotos,
                onChooseFiles: {
                    focusRestore.fileImporterWillPresent()
                    isFileImporterPresented = true
                },
                onCaptureCameraPhoto: onCaptureCameraPhoto,
                onCommitPhotos: onCommitPhotos,
                onPickQuickPhoto: onPickQuickPhoto
            )
            .allowsHitTesting(picker.isPresented)
            .accessibilityHidden(!picker.isPresented)
            .zIndex(20)
        }
        .coordinateSpace(name: coordinateSpaceName)
        .onPreferenceChange(AidenAttachmentButtonCenterPreferenceKey.self) { center in
            guard attachmentButtonCenter != center else { return }
            attachmentButtonCenter = center
        }
        .onPreferenceChange(AidenComposerTopYPreferenceKey.self) { topY in
            guard composerTopY != topY else { return }
            composerTopY = topY
        }
        .onChange(of: picker.isPresented) { wasPresented, isPresented in
            if !wasPresented, isPresented {
                let focused = isComposerFocused?() ?? Self.activeWindowHasFocusedComposerTextView()
                focusRestore.overlayWillPresent(wasFocused: focused)
                session.putAwayKeyboard()
            } else if wasPresented, !isPresented {
                if !isBusy, focusRestore.overlayDismissed(restoresFocus: attachmentMenuRestoresFocus) {
                    session.raiseKeyboard()
                } else if isBusy {
                    focusRestore.reset()
                }
            }
        }
        .fileImporter(
            isPresented: $isFileImporterPresented,
            allowedContentTypes: allowedContentTypes,
            allowsMultipleSelection: true
        ) { result in
            switch result {
            case .success(let urls):
                if !urls.isEmpty {
                    onImportFiles(urls)
                }
            case .failure(let error):
                if !aidenIsCancellation(error), (error as? CocoaError)?.code != .userCancelled {
                    onFileImportError?(error)
                }
            }
            if !isBusy, focusRestore.fileImporterFinished(
                restoresFocus: attachmentMenuRestoresFocus,
                overlayStillPresented: picker.isPresented
            ) {
                session.raiseKeyboard()
            } else if isBusy {
                focusRestore.reset()
            }
        }
        .onChange(of: isFileImporterPresented) { wasPresented, isPresented in
            // Handles system sheet cancellation paths where SwiftUI dismisses
            // `isFileImporterPresented` before or without invoking completion.
            if wasPresented, !isPresented, focusRestore.isAwaitingFileImporter {
                if !isBusy, focusRestore.fileImporterFinished(
                    restoresFocus: attachmentMenuRestoresFocus,
                    overlayStillPresented: picker.isPresented
                ) {
                    session.raiseKeyboard()
                } else if isBusy {
                    focusRestore.reset()
                }
            }
        }
    }

    /// Checks for an editable `UITextView` first responder (Aiden's multiline
    /// composer field) rather than any `UITextField` / `UISearchTextField` so
    /// dismissing the attachment menu never steals focus from a search bar.
    private static func activeWindowHasFocusedComposerTextView() -> Bool {
        for scene in UIApplication.shared.connectedScenes {
            guard let windowScene = scene as? UIWindowScene else { continue }
            for window in windowScene.windows where window.isKeyWindow {
                if containsFirstResponderEditableTextView(in: window) { return true }
            }
        }
        return false
    }

    private static func containsFirstResponderEditableTextView(in view: UIView) -> Bool {
        if let textView = view as? UITextView, textView.isEditable, textView.isFirstResponder {
            return true
        }
        return view.subviews.contains(where: containsFirstResponderEditableTextView(in:))
    }
}

extension View {
    func aidenAttachmentOverlay(
        picker: AidenAttachmentPickerState,
        session: AidenComposerSession,
        coordinateSpaceName: String,
        attachmentCapacity: Int,
        canChoosePhotos: Bool,
        isBotChat: Bool = false,
        isBusy: Bool,
        allowedContentTypes: [UTType],
        attachmentMenuRestoresFocus: Bool = true,
        isComposerFocused: (() -> Bool)? = nil,
        onUnavailableBotPhotos: @escaping () -> Void = {},
        onCaptureCameraPhoto: @escaping (Data) -> Void,
        onCommitPhotos: @escaping () -> Void,
        onPickQuickPhoto: ((AidenQuickPhotoSelection) -> Void)? = nil,
        onImportFiles: @escaping ([URL]) -> Void,
        onFileImportError: ((Error) -> Void)? = nil
    ) -> some View {
        modifier(
            AidenAttachmentOverlayModifier(
                picker: picker,
                session: session,
                coordinateSpaceName: coordinateSpaceName,
                attachmentCapacity: attachmentCapacity,
                canChoosePhotos: canChoosePhotos,
                isBotChat: isBotChat,
                isBusy: isBusy,
                allowedContentTypes: allowedContentTypes,
                attachmentMenuRestoresFocus: attachmentMenuRestoresFocus,
                isComposerFocused: isComposerFocused,
                onUnavailableBotPhotos: onUnavailableBotPhotos,
                onCaptureCameraPhoto: onCaptureCameraPhoto,
                onCommitPhotos: onCommitPhotos,
                onPickQuickPhoto: onPickQuickPhoto,
                onImportFiles: onImportFiles,
                onFileImportError: onFileImportError
            )
        )
    }
}

/// A tap anywhere on a transcript, on a message or between messages, puts the
/// keyboard away. On iOS 26 a SwiftUI tap gesture on the scroll view never
/// fires: selectable text and the scroll view take the touch first. A UIKit
/// recogniser that recognises alongside them and lets the touch through still
/// sees it, so links, buttons and text selection keep working.
struct AidenTranscriptTap: UIGestureRecognizerRepresentable {
    let onTap: () -> Void

    func makeUIGestureRecognizer(context: Context) -> UITapGestureRecognizer {
        let recognizer = UITapGestureRecognizer()
        recognizer.cancelsTouchesInView = false
        recognizer.delaysTouchesEnded = false
        recognizer.delegate = context.coordinator
        return recognizer
    }

    func handleUIGestureRecognizerAction(_ recognizer: UITapGestureRecognizer, context: Context) {
        guard recognizer.state == .ended else { return }
        // Resigning in UIKit too, in this window only, in case focus is slow to follow.
        recognizer.view?.window?.endEditing(false)
        onTap()
    }

    func makeCoordinator(converter: CoordinateSpaceConverter) -> Coordinator { Coordinator() }

    final class Coordinator: NSObject, UIGestureRecognizerDelegate {
        func gestureRecognizer(
            _ gestureRecognizer: UIGestureRecognizer,
            shouldRecognizeSimultaneouslyWith otherGestureRecognizer: UIGestureRecognizer
        ) -> Bool {
            true
        }

        func gestureRecognizer(
            _ gestureRecognizer: UIGestureRecognizer,
            shouldRequireFailureOf otherGestureRecognizer: UIGestureRecognizer
        ) -> Bool {
            false
        }
    }
}
