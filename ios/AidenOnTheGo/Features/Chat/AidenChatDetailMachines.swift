import Foundation

/// Whether a chat's screen is unseen, showing, being rebuilt by a fold or
/// layout swap, awaiting its rebuilt view, hidden while still on a tab, or
/// gone. Pure transition logic owned by `AidenChatScreen`.
struct AidenChatScreenLifetimeMachine: Equatable, Sendable {
    typealias Token = UInt64

    enum State: Equatable, Sendable {
        case unseen
        case showing(count: Int)
        case rebuilding(count: Int)
        case awaitingRebuiltView(token: Token)
        case hidden
        case left
    }

    enum Event: Equatable, Sendable {
        case appeared
        case rebuilding
        case disappeared(isKept: Bool)
        case backstopFired(token: Token, isKept: Bool)
        case pathsChecked(isKept: Bool)
    }

    enum Effect: Equatable, Sendable {
        case cancelBackstop
        case startBackstop(Token)
        case runHidden
        case runHeldHide
        case runLeft
    }

    private(set) var state: State = .unseen
    private var lastToken: Token = 0

    var isShowing: Bool {
        switch state {
        case .showing, .rebuilding: true
        case .unseen, .awaitingRebuiltView, .hidden, .left: false
        }
    }

    var isRebuilding: Bool {
        switch state {
        case .rebuilding, .awaitingRebuiltView: true
        case .unseen, .showing, .hidden, .left: false
        }
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (state, event) {
        case (.unseen, .appeared), (.hidden, .appeared), (.left, .appeared):
            state = .showing(count: 1)
            return []
        case (.showing(let count), .appeared):
            state = .showing(count: count + 1)
            return []
        case (.rebuilding(let count), .appeared):
            state = .showing(count: count + 1)
            return [.cancelBackstop]
        case (.awaitingRebuiltView, .appeared):
            state = .showing(count: 1)
            return [.cancelBackstop]

        case (.showing(let count), .rebuilding):
            state = .rebuilding(count: count)
            return []
        case (.rebuilding, .rebuilding), (.unseen, .rebuilding), (.awaitingRebuiltView, .rebuilding),
             (.hidden, .rebuilding), (.left, .rebuilding):
            return []

        case (.showing(let count), .disappeared(let isKept)):
            if count > 1 {
                state = .showing(count: count - 1)
                return []
            }
            if isKept {
                state = .hidden
                return [.runHidden]
            }
            state = .left
            return [.runHidden, .runLeft]
        case (.rebuilding(let count), .disappeared):
            if count > 1 {
                state = .rebuilding(count: count - 1)
                return []
            }
            lastToken += 1
            state = .awaitingRebuiltView(token: lastToken)
            return [.startBackstop(lastToken)]
        case (.unseen, .disappeared), (.awaitingRebuiltView, .disappeared),
             (.hidden, .disappeared), (.left, .disappeared):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []

        case (.awaitingRebuiltView(let current), .backstopFired(let token, let isKept)):
            guard current == token else { return [] }
            if isKept {
                state = .hidden
                return [.runHeldHide]
            }
            state = .left
            return [.runHeldHide, .runLeft]
        case (.unseen, .backstopFired), (.showing, .backstopFired), (.rebuilding, .backstopFired),
             (.hidden, .backstopFired), (.left, .backstopFired):
            return []

        case (.unseen, .pathsChecked(let isKept)), (.hidden, .pathsChecked(let isKept)):
            guard !isKept else { return [] }
            state = .left
            return [.runLeft]
        case (.showing, .pathsChecked), (.rebuilding, .pathsChecked),
             (.awaitingRebuiltView, .pathsChecked), (.left, .pathsChecked):
            return []
        }
    }
}

/// Pair 1 of `chat-detail-presentations`: workspace file sheet with its
/// optional initial file reference, held as one value so a stale reference
/// cannot outlive dismissal.
struct AidenWorkspaceFilePresentationMachine: Equatable, Sendable {
    enum State: Equatable, Sendable {
        case closed
        case open(reference: String?)
    }

    enum Event: Equatable, Sendable {
        case open(reference: String?)
        case dismiss
    }

    private(set) var state: State = .closed

    var isPresented: Bool {
        if case .open = state { return true }
        return false
    }

    var reference: String? {
        if case .open(let reference) = state { return reference }
        return nil
    }

    mutating func handle(_ event: Event) {
        switch (state, event) {
        case (.closed, .open(let reference)), (.open, .open(let reference)):
            state = .open(reference: reference)
        case (.open, .dismiss):
            state = .closed
        case (.closed, .dismiss):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
        }
    }
}

/// Pair 2 of `chat-detail-presentations`: rename alert and its draft title.
struct AidenRenamePromptMachine: Equatable, Sendable {
    enum State: Equatable, Sendable {
        case closed
        case editing(title: String)
    }

    enum Event: Equatable, Sendable {
        case begin(title: String)
        case edit(String)
        case dismiss
    }

    private(set) var state: State = .closed

    var isPresented: Bool {
        if case .editing = state { return true }
        return false
    }

    var title: String {
        if case .editing(let title) = state { return title }
        return ""
    }

    var trimmedTitle: String? {
        guard case .editing(let title) = state else { return nil }
        let trimmed = title.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? nil : trimmed
    }

    mutating func handle(_ event: Event) {
        switch (state, event) {
        case (.closed, .begin(let title)), (.editing, .begin(let title)):
            state = .editing(title: title)
        case (.editing, .edit(let title)):
            state = .editing(title: title)
        case (.closed, .edit):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
        case (.editing, .dismiss):
            state = .closed
        case (.closed, .dismiss):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
        }
    }
}

/// `chat-browser-recording-card`: fetches a browser recording file, owns it
/// while the player is presented, and deletes it on release or disposal.
/// Disposing clears any previous failure so a reused card never shows a stale error.
struct AidenBrowserRecordingCardMachine: Equatable, Sendable {
    typealias Token = UInt64

    enum Failure: Equatable, Sendable {
        case missing
        case failed

        var load: AidenBrowserRecordingLoad {
            switch self {
            case .missing: .missing
            case .failed: .failed
            }
        }
    }

    enum State: Equatable, Sendable {
        case idle
        case loading(Token)
        case playing(URL)
        case failed(Failure)
        case disposed
    }

    enum Event: Equatable, Sendable {
        case activate
        case play
        case finished(Token, AidenBrowserRecordingLoad)
        case release(URL)
        case dispose
    }

    enum Effect: Equatable, Sendable {
        case load(Token)
        case removeFile(URL)
    }

    private(set) var state: State = .idle
    private var lastToken: Token = 0

    var isLoading: Bool {
        if case .loading = state { return true }
        return false
    }

    var failure: AidenBrowserRecordingLoad? {
        if case .failed(let failure) = state { return failure.load }
        return nil
    }

    var playingURL: URL? {
        if case .playing(let url) = state { return url }
        return nil
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (state, event) {
        case (.disposed, .activate):
            state = .idle
            return []
        case (.idle, .activate), (.loading, .activate), (.playing, .activate), (.failed, .activate):
            return []

        case (.idle, .play), (.failed, .play):
            lastToken += 1
            state = .loading(lastToken)
            return [.load(lastToken)]
        case (.playing(let previous), .play):
            lastToken += 1
            state = .loading(lastToken)
            return [.removeFile(previous), .load(lastToken)]
        case (.loading, .play), (.disposed, .play):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []

        case (.loading(let current), .finished(let token, let result)):
            guard current == token else {
                if case .ready(let file) = result { return [.removeFile(file)] }
                return []
            }
            switch result {
            case .ready(let file):
                state = .playing(file)
                return []
            case .missing:
                state = .failed(.missing)
                return []
            case .failed:
                state = .failed(.failed)
                return []
            }
        case (.idle, .finished(_, let result)), (.playing, .finished(_, let result)),
             (.failed, .finished(_, let result)), (.disposed, .finished(_, let result)):
            if case .ready(let file) = result { return [.removeFile(file)] }
            return []

        case (.playing(let current), .release(let file)):
            guard current == file else { return [] }
            state = .idle
            return [.removeFile(file)]
        case (.idle, .release), (.loading, .release), (.failed, .release), (.disposed, .release):
            return []

        case (.playing(let file), .dispose):
            lastToken += 1
            state = .disposed
            return [.removeFile(file)]
        case (.idle, .dispose), (.loading, .dispose), (.failed, .dispose), (.disposed, .dispose):
            lastToken += 1
            state = .disposed
            return []
        }
    }
}

/// `chat-visual-viewer-presentation`: the full-screen interactive visual viewer
/// and the image gallery that can follow it once the viewer finishes dismissing.
struct AidenVisualViewerPresentationMachine: Equatable, Sendable {
    enum State: Equatable, Sendable {
        case closed
        case viewer
        case viewerThenGallery(String)
        case leavingViewer(then: String?)
        case gallery(String)
    }

    enum Event: Equatable, Sendable {
        case openViewer
        case requestGalleryFromViewer(String)
        case beginViewerDismiss
        case viewerDismissed
        case openGallery(String)
        case galleryDismissed
    }

    private(set) var state: State = .closed

    var isViewerPresented: Bool {
        switch state {
        case .viewer, .viewerThenGallery: true
        case .closed, .leavingViewer, .gallery: false
        }
    }

    var gallerySelection: AidenAttachmentGallerySelection? {
        if case .gallery(let id) = state { return AidenAttachmentGallerySelection(id: id) }
        return nil
    }

    var galleryAttachmentID: String? {
        if case .gallery(let id) = state { return id }
        return nil
    }

    mutating func handle(_ event: Event) {
        switch (state, event) {
        case (.closed, .openViewer):
            state = .viewer
        case (.viewer, .openViewer), (.viewerThenGallery, .openViewer),
             (.leavingViewer, .openViewer), (.gallery, .openViewer):
            AidenMachineTrace.refused(event, in: state, by: Self.self)

        case (.viewer, .requestGalleryFromViewer(let id)),
             (.viewerThenGallery, .requestGalleryFromViewer(let id)):
            state = .viewerThenGallery(id)
        case (.closed, .requestGalleryFromViewer), (.leavingViewer, .requestGalleryFromViewer),
             (.gallery, .requestGalleryFromViewer):
            AidenMachineTrace.refused(event, in: state, by: Self.self)

        case (.viewer, .beginViewerDismiss):
            state = .leavingViewer(then: nil)
        case (.viewerThenGallery(let id), .beginViewerDismiss):
            state = .leavingViewer(then: id)
        case (.leavingViewer, .beginViewerDismiss), (.closed, .beginViewerDismiss):
            break
        case (.gallery, .beginViewerDismiss):
            AidenMachineTrace.refused(event, in: state, by: Self.self)

        case (.leavingViewer(let id), .viewerDismissed):
            state = id.map(State.gallery) ?? .closed
        case (.viewer, .viewerDismissed):
            state = .closed
        case (.viewerThenGallery(let id), .viewerDismissed):
            state = .gallery(id)
        case (.closed, .viewerDismissed), (.gallery, .viewerDismissed):
            AidenMachineTrace.refused(event, in: state, by: Self.self)

        case (.closed, .openGallery(let id)):
            state = .gallery(id)
        case (.viewer, .openGallery), (.viewerThenGallery, .openGallery),
             (.leavingViewer, .openGallery), (.gallery, .openGallery):
            AidenMachineTrace.refused(event, in: state, by: Self.self)

        case (.gallery, .galleryDismissed):
            state = .closed
        case (.closed, .galleryDismissed), (.viewer, .galleryDismissed),
             (.viewerThenGallery, .galleryDismissed), (.leavingViewer, .galleryDismissed):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
        }
    }
}
