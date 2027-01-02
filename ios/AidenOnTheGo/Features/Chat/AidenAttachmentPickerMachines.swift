import Foundation

/// Pure visual presentation machine for `AidenAttachmentPickerOverlay`
/// (`chat-attachment-picker-overlay`). Models the four visual phases:
/// `hidden`, `mounting`, `shown`, and `closing`, token-fencing both the
/// next-frame mount reveal and the delayed unmount after close.
struct AidenAttachmentOverlayMachine: Equatable, Sendable {
    typealias Token = UInt64

    enum State: Equatable, Sendable {
        case hidden
        case mounting(mode: AidenAttachmentPickerMode, token: Token)
        case shown(mode: AidenAttachmentPickerMode)
        case closing(mode: AidenAttachmentPickerMode, token: Token)
    }

    enum Event: Equatable, Sendable {
        case modeChanged(AidenAttachmentPickerMode, reduceMotion: Bool)
        case mountFrameArrived(token: Token)
        case closeFinished(token: Token)
    }

    enum Effect: Equatable, Sendable {
        case scheduleMountReveal(token: Token, mode: AidenAttachmentPickerMode)
        case scheduleCloseFinish(token: Token, mode: AidenAttachmentPickerMode)
    }

    private(set) var state: State = .hidden
    private var lastToken: Token = 0

    var renderedMode: AidenAttachmentPickerMode {
        switch state {
        case .hidden: .closed
        case .mounting(let mode, _), .shown(let mode), .closing(let mode, _): mode
        }
    }

    var isVisuallyPresented: Bool {
        if case .shown = state { return true }
        return false
    }

    private mutating func nextToken() -> Token {
        lastToken += 1
        return lastToken
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (state, event) {
        case (.hidden, .modeChanged(.closed, _)):
            return []

        case (.hidden, .modeChanged(let newMode, _)):
            let token = nextToken()
            state = .mounting(mode: newMode, token: token)
            return [.scheduleMountReveal(token: token, mode: newMode)]

        case (.mounting(let current, _), .modeChanged(.closed, let reduceMotion)),
             (.shown(let current), .modeChanged(.closed, let reduceMotion)):
            if current != .quickPhotos && reduceMotion {
                state = .hidden
                return []
            }
            let token = nextToken()
            state = .closing(mode: current, token: token)
            return [.scheduleCloseFinish(token: token, mode: current)]

        case (.closing, .modeChanged(.closed, _)):
            return []

        case (.mounting(let current, _), .modeChanged(let newMode, _)),
             (.shown(let current), .modeChanged(let newMode, _)),
             (.closing(let current, _), .modeChanged(let newMode, _)):
            let familyChanged = (current == .quickPhotos) != (newMode == .quickPhotos)
            if familyChanged || !isVisuallyPresented {
                let token = nextToken()
                state = .mounting(mode: newMode, token: token)
                return [.scheduleMountReveal(token: token, mode: newMode)]
            }
            state = .shown(mode: newMode)
            return []

        case (.mounting(let mode, let current), .mountFrameArrived(let token)):
            guard current == token else { return [] }
            state = .shown(mode: mode)
            return []

        case (.hidden, .mountFrameArrived), (.shown, .mountFrameArrived), (.closing, .mountFrameArrived):
            return []

        case (.closing(_, let current), .closeFinished(let token)):
            guard current == token else { return [] }
            state = .hidden
            return []

        case (.hidden, .closeFinished), (.mounting, .closeFinished), (.shown, .closeFinished):
            return []
        }
    }
}

/// Pure mode and photo-library state machine for `AidenAttachmentPickerState`
/// (`chat-attachment-picker-library`). Token-fences async PhotoKit fetches so
/// stale loads can never land after switching to menu/camera or dismissing.
struct AidenAttachmentPickerLibraryMachine: Equatable, Sendable {
    enum PhotoPhase: Equatable, Sendable {
        case loading(generation: Int)
        case ready(limited: Bool, selectedIDs: [String])
        case empty
        case denied
    }

    enum State: Equatable, Sendable {
        case closed
        case menu
        case quickPhotos(generation: Int)
        case photos(PhotoPhase)
        case camera
    }

    enum Event: Equatable, Sendable {
        case openMenu
        case openQuickPhotos
        case beginShowingPhotos
        case beginShowingCamera
        case backToMenu
        case dismiss
        case reset
        case markLibraryForRefresh
        case libraryLoaded(generation: Int, assetIDs: [String], authorized: Bool, limited: Bool)
        case toggleAsset(id: String, capacity: Int)
        case commitStarted
    }

    enum Effect: Equatable, Sendable {
        case selectionChanged
    }

    private(set) var state: State = .closed
    private(set) var libraryGeneration: Int = 0
    private(set) var quickPhotosGeneration: Int = 0

    var mode: AidenAttachmentPickerMode {
        switch state {
        case .closed: .closed
        case .menu: .menu
        case .quickPhotos: .quickPhotos
        case .photos: .photos
        case .camera: .camera
        }
    }

    var libraryStatus: AidenPhotoLibraryStatus {
        guard case .photos(let phase) = state else { return .idle }
        switch phase {
        case .loading: return .loading
        case .ready(let limited, _): return .ready(limited: limited)
        case .empty: return .empty
        case .denied: return .denied
        }
    }

    var selectedAssetIDs: [String] {
        if case .photos(.ready(_, let selected)) = state { return selected }
        return []
    }

    func isCurrentLibraryLoad(_ generation: Int) -> Bool {
        mode == .photos && generation == libraryGeneration
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch event {
        case .openMenu, .backToMenu:
            libraryGeneration &+= 1
            state = .menu
            return []

        case .openQuickPhotos:
            libraryGeneration &+= 1
            quickPhotosGeneration &+= 1
            state = .quickPhotos(generation: quickPhotosGeneration)
            return []

        case .beginShowingPhotos:
            libraryGeneration &+= 1
            state = .photos(.loading(generation: libraryGeneration))
            return []

        case .beginShowingCamera:
            libraryGeneration &+= 1
            state = .camera
            return []

        case .dismiss, .reset, .commitStarted:
            libraryGeneration &+= 1
            state = .closed
            return []

        case .markLibraryForRefresh:
            libraryGeneration &+= 1
            if mode == .photos {
                state = .photos(.loading(generation: libraryGeneration))
            }
            return []

        case .libraryLoaded(let generation, let assetIDs, let authorized, let limited):
            guard isCurrentLibraryLoad(generation) else { return [] }
            guard authorized else {
                state = .photos(.denied)
                return []
            }
            if assetIDs.isEmpty {
                state = .photos(.empty)
                return []
            }
            let visible = AidenAttachmentPickerPolicy.visibleSelection(selectedAssetIDs, visibleIDs: Set(assetIDs))
            state = .photos(.ready(limited: limited, selectedIDs: visible))
            return []

        case .toggleAsset(let id, let capacity):
            guard case .photos(.ready(let limited, let selected)) = state else {
                AidenMachineTrace.refused(event, in: state, by: Self.self)
                return []
            }
            let next = AidenAttachmentPickerPolicy.toggledSelection(selected, id: id, capacity: capacity)
            guard next != selected else { return [] }
            state = .photos(.ready(limited: limited, selectedIDs: next))
            return [.selectionChanged]
        }
    }
}

/// Pure thumbnail request machine for `AidenPhotoAssetThumbnail`
/// (`chat-photo-asset-thumbnail`). Token-fences PhotoKit thumbnail callbacks
/// against cell reuse and disappearance.
struct AidenPhotoThumbnailMachine: Equatable, Sendable {
    typealias Token = UInt64

    enum State: Equatable, Sendable {
        case idle
        case requesting(assetID: String, token: Token)
        case loaded(assetID: String)
        case failed(assetID: String)
    }

    enum Event: Equatable, Sendable {
        case appear(assetID: String)
        case assetChanged(assetID: String)
        case disappear
        case completed(token: Token, succeeded: Bool)
    }

    enum Effect: Equatable, Sendable {
        case cancelRequest
        case clearImage
        case startRequest(assetID: String, token: Token)
    }

    private(set) var state: State = .idle
    private var lastToken: Token = 0

    private mutating func nextToken() -> Token {
        lastToken += 1
        return lastToken
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (state, event) {
        case (.idle, .appear(let assetID)),
             (.failed, .appear(let assetID)):
            let token = nextToken()
            state = .requesting(assetID: assetID, token: token)
            return [.startRequest(assetID: assetID, token: token)]

        case (.requesting(let currentID, _), .appear(let assetID)) where currentID == assetID,
             (.loaded(let currentID), .appear(let assetID)) where currentID == assetID:
            return []

        case (.requesting, .appear(let assetID)),
             (.loaded, .appear(let assetID)):
            let token = nextToken()
            state = .requesting(assetID: assetID, token: token)
            return [.cancelRequest, .clearImage, .startRequest(assetID: assetID, token: token)]

        case (.requesting(let currentID, _), .assetChanged(let assetID)) where currentID == assetID,
             (.loaded(let currentID), .assetChanged(let assetID)) where currentID == assetID:
            return []

        case (.idle, .assetChanged(let assetID)),
             (.requesting, .assetChanged(let assetID)),
             (.loaded, .assetChanged(let assetID)),
             (.failed, .assetChanged(let assetID)):
            let token = nextToken()
            state = .requesting(assetID: assetID, token: token)
            return [.cancelRequest, .clearImage, .startRequest(assetID: assetID, token: token)]

        case (.requesting, .disappear):
            state = .idle
            return [.cancelRequest]

        case (.idle, .disappear), (.loaded, .disappear), (.failed, .disappear):
            state = .idle
            return []

        case (.requesting(let assetID, let current), .completed(let token, let succeeded)):
            guard current == token else { return [] }
            state = succeeded ? .loaded(assetID: assetID) : .failed(assetID: assetID)
            return []

        case (.idle, .completed), (.loaded, .completed), (.failed, .completed):
            return []
        }
    }
}
