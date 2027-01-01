import Observation
import Photos
import SwiftUI
import UIKit

enum AidenAttachmentPickerMode: Equatable, Sendable {
    case closed
    case menu
    case camera
    case photos
    case quickPhotos
}

enum AidenAttachmentPickerPolicy {
    static let maximumAttachments = 10
    static let maximumVisiblePhotos = 180

    static func availableCapacity(pendingCount: Int) -> Int {
        max(0, maximumAttachments - pendingCount)
    }

    static func toggledSelection(
        _ selected: [String],
        id: String,
        capacity: Int
    ) -> [String] {
        if selected.contains(id) {
            return selected.filter { $0 != id }
        }
        guard selected.count < max(0, capacity) else { return selected }
        return selected + [id]
    }

    static func visibleSelection(_ selected: [String], visibleIDs: Set<String>) -> [String] {
        selected.filter(visibleIDs.contains)
    }

    static func confirmationLabel(count: Int) -> String {
        count == 1 ? "Add 1 Photo" : "Add \(count) Photos"
    }

    static func canPresent(
        isReadOnly: Bool,
        isStreaming: Bool,
        isUploading: Bool,
        isPreparing: Bool,
        capacity: Int
    ) -> Bool {
        !isReadOnly && !isStreaming && !isUploading && !isPreparing && capacity > 0
    }
}

enum AidenAttachmentPickerPresentationMotion {
    static let hiddenScale: CGFloat = 0.96
    static let hiddenVerticalOffset: CGFloat = 8
    static let entranceDuration: TimeInterval = 0.2
    static let exitDuration: TimeInterval = 0.16

    static func transition(isPresented: Bool, reduceMotion: Bool) -> Animation? {
        guard !reduceMotion else { return nil }
        return .easeOut(duration: isPresented ? entranceDuration : exitDuration)
    }
}

struct AidenAttachmentLifecycleFence {
    private(set) var activeID: UUID?

    mutating func begin() -> UUID {
        let id = UUID()
        activeID = id
        return id
    }

    mutating func invalidate() {
        activeID = nil
    }

    mutating func consume(_ id: UUID) -> Bool {
        guard activeID == id else { return false }
        activeID = nil
        return true
    }
}

struct AidenAttachmentPhotoCommit {
    let id: UUID
    let assets: [PHAsset]
}

/// A wide landscape window, at regular width (an iPad, an open iPhone Duo),
/// keeps the picker over a centered column. Decided by size class, not by the
/// kind of device.
struct AidenChatReadableLayout {
    static let landscapeWidthFraction: CGFloat = 0.5

    static func usesCenteredLandscapeColumn(
        containerSize: CGSize,
        windowSize: CGSize? = nil,
        widthIsRegular: Bool
    ) -> Bool {
        let referenceSize = if let windowSize,
                               windowSize.width > 0,
                               windowSize.height > 0 {
            windowSize
        } else {
            containerSize
        }
        return widthIsRegular && referenceSize.width >= 760 && referenceSize.width > referenceSize.height
    }

    static func contentWidth(
        containerSize: CGSize,
        windowSize: CGSize? = nil,
        widthIsRegular: Bool
    ) -> CGFloat {
        let width = max(1, containerSize.width)
        guard usesCenteredLandscapeColumn(
            containerSize: containerSize,
            windowSize: windowSize,
            widthIsRegular: widthIsRegular
        ) else {
            return width
        }
        let referenceWidth = if let windowSize,
                                windowSize.width > 0,
                                windowSize.height > 0 {
            windowSize.width
        } else {
            width
        }
        return min(width, floor(referenceWidth * landscapeWidthFraction))
    }

    static func horizontalInset(
        containerSize: CGSize,
        windowSize: CGSize? = nil,
        widthIsRegular: Bool
    ) -> CGFloat {
        (
            max(1, containerSize.width) - contentWidth(
                containerSize: containerSize,
                windowSize: windowSize,
                widthIsRegular: widthIsRegular
            )
        ) / 2
    }
}

/// Reports the bounds of the actual SwiftUI window rather than the current
/// detail column. That keeps iPad landscape decisions stable across split view,
/// Stage Manager, keyboard presentation, and rotation.
struct AidenWindowSizeReader: UIViewRepresentable {
    let onChange: @MainActor (CGSize) -> Void

    func makeUIView(context: Context) -> AidenWindowSizeObservationView {
        AidenWindowSizeObservationView(onChange: onChange)
    }

    func updateUIView(_ uiView: AidenWindowSizeObservationView, context: Context) {
        uiView.onChange = onChange
        uiView.publishIfNeeded()
    }
}

final class AidenWindowSizeObservationView: UIView {
    var onChange: @MainActor (CGSize) -> Void
    private var lastPublishedSize = CGSize.zero

    init(onChange: @escaping @MainActor (CGSize) -> Void) {
        self.onChange = onChange
        super.init(frame: .zero)
        isUserInteractionEnabled = false
        isHidden = true
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { nil }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        publishIfNeeded()
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        publishIfNeeded()
    }

    func publishIfNeeded() {
        guard let window else { return }
        let size = window.bounds.size
        guard size != lastPublishedSize else { return }
        lastPublishedSize = size
        Task { @MainActor [onChange] in onChange(size) }
    }
}

struct AidenAttachmentPickerLayout {
    static let photoColumnCount = 3
    static let photoGridSpacing: CGFloat = 1.5
    static let expandedMaximumWidth: CGFloat = 620
    static let expandedMaximumHeight: CGFloat = 700

    let panelSize: CGSize
    let leadingPadding: CGFloat
    let bottomPadding: CGFloat
    let scaleAnchor: UnitPoint

    static func resolve(
        containerSize: CGSize,
        windowSize: CGSize? = nil,
        mode: AidenAttachmentPickerMode,
        attachmentButtonCenter: CGPoint?,
        composerTopY: CGFloat? = nil,
        widthIsRegular: Bool,
        includesQuickPhotos: Bool = false
    ) -> Self {
        let containerWidth = max(1, containerSize.width)
        let containerHeight = max(1, containerSize.height)
        let centersLandscapeColumn = AidenChatReadableLayout.usesCenteredLandscapeColumn(
            containerSize: containerSize,
            windowSize: windowSize,
            widthIsRegular: widthIsRegular
        )
        let readableWidth = AidenChatReadableLayout.contentWidth(
            containerSize: containerSize,
            windowSize: windowSize,
            widthIsRegular: widthIsRegular
        )
        let readableInset = AidenChatReadableLayout.horizontalInset(
            containerSize: containerSize,
            windowSize: windowSize,
            widthIsRegular: widthIsRegular
        )
        let fallbackButtonCenter = CGPoint(x: 50, y: containerHeight - 36)
        let buttonCenter = attachmentButtonCenter ?? fallbackButtonCenter

        if mode == .quickPhotos {
            let panelWidth: CGFloat
            let leadingPadding: CGFloat
            if centersLandscapeColumn {
                panelWidth = min(expandedMaximumWidth, max(1, readableWidth - 24))
                leadingPadding = readableInset + ((readableWidth - panelWidth) / 2)
            } else {
                panelWidth = min(expandedMaximumWidth, max(1, containerWidth - 24))
                leadingPadding = max(12, (containerWidth - panelWidth) / 2)
            }
            let rawBottomPadding: CGFloat = if let composerTopY, composerTopY.isFinite, composerTopY > 0 {
                max(
                    AidenQuickPhotoStripMotion.minimumBottomPadding,
                    containerHeight - composerTopY + AidenQuickPhotoStripMotion.composerGap
                )
            } else {
                max(
                    AidenQuickPhotoStripMotion.minimumBottomPadding,
                    containerHeight - buttonCenter.y + 36
                )
            }
            let maxBottomPadding = max(12, containerHeight - 12 - min(AidenQuickPhotoStripMotion.stripHeight, max(1, containerHeight - 24)))
            let bottomPadding = min(rawBottomPadding, maxBottomPadding)
            let availableHeight = max(1, containerHeight - bottomPadding - 12)
            let panelHeight = min(AidenQuickPhotoStripMotion.stripHeight, availableHeight)
            let panelOriginY = containerHeight - bottomPadding - panelHeight
            return Self(
                panelSize: CGSize(width: panelWidth, height: panelHeight),
                leadingPadding: leadingPadding,
                bottomPadding: bottomPadding,
                scaleAnchor: UnitPoint(
                    x: boundedAnchor((buttonCenter.x - leadingPadding) / panelWidth),
                    y: boundedAnchor((buttonCenter.y - panelOriginY) / panelHeight)
                )
            )
        }

        let expanded = mode == .photos || mode == .camera
        let usesWidePresentation = expanded && containerWidth >= 700
        let edgePadding: CGFloat = usesWidePresentation ? 28 : 12
        let panelWidth: CGFloat
        let leadingPadding: CGFloat
        if centersLandscapeColumn {
            panelWidth = min(expandedMaximumWidth, max(1, readableWidth - 24))
            leadingPadding = readableInset + ((readableWidth - panelWidth) / 2)
        } else if expanded {
            panelWidth = min(expandedMaximumWidth, max(1, containerWidth - (edgePadding * 2)))
            leadingPadding = edgePadding
        } else {
            panelWidth = min(expandedMaximumWidth, max(1, containerWidth - 24))
            leadingPadding = max(12, (containerWidth - panelWidth) / 2)
        }
        let bottomPadding: CGFloat = expanded ? (usesWidePresentation ? 18 : 8) : 12
        let availableHeight = max(1, containerHeight - bottomPadding - 12)
        let preferredExpandedHeight = max(460, containerHeight * 0.66)
        let preferredMenuHeight: CGFloat = includesQuickPhotos ? 396 : 292
        let panelHeight = expanded
            ? min(expandedMaximumHeight, min(preferredExpandedHeight, availableHeight))
            : min(preferredMenuHeight, availableHeight)
        let panelOriginY = containerHeight - bottomPadding - panelHeight

        return Self(
            panelSize: CGSize(width: panelWidth, height: panelHeight),
            leadingPadding: leadingPadding,
            bottomPadding: bottomPadding,
            scaleAnchor: UnitPoint(
                x: boundedAnchor((buttonCenter.x - leadingPadding) / panelWidth),
                y: boundedAnchor((buttonCenter.y - panelOriginY) / panelHeight)
            )
        )
    }

    static func photoCellSide(panelWidth: CGFloat) -> CGFloat {
        let totalSpacing = photoGridSpacing * CGFloat(photoColumnCount - 1)
        return max(1, floor((panelWidth - totalSpacing) / CGFloat(photoColumnCount)))
    }

    private static func boundedAnchor(_ value: CGFloat) -> CGFloat {
        min(1.35, max(-0.25, value))
    }
}

enum AidenPhotoLibraryStatus: Equatable, Sendable {
    case idle
    case loading
    case denied
    case empty
    case ready(limited: Bool)
}

@MainActor
@Observable
final class AidenAttachmentPickerState {
    private(set) var mode: AidenAttachmentPickerMode = .closed
    private(set) var libraryStatus: AidenPhotoLibraryStatus = .idle
    private(set) var assets: [PHAsset] = []
    private(set) var selectedAssetIDs: [String] = []
    private(set) var selectionFeedbackSequence = 0
    /// Incremented synchronously on every `openQuickPhotos()` so a fresh
    /// out-of-process `PHPickerViewController` mounts once per open (no double XPC).
    private(set) var quickPhotosGeneration = 0
    @ObservationIgnored private var machine = AidenAttachmentPickerLibraryMachine()
    @ObservationIgnored private var commitFence = AidenAttachmentLifecycleFence()

    var isPresented: Bool { mode != .closed }

    private func publish(_ effects: [AidenAttachmentPickerLibraryMachine.Effect] = []) {
        if mode != machine.mode { mode = machine.mode }
        if libraryStatus != machine.libraryStatus { libraryStatus = machine.libraryStatus }
        if selectedAssetIDs != machine.selectedAssetIDs { selectedAssetIDs = machine.selectedAssetIDs }
        if quickPhotosGeneration != machine.quickPhotosGeneration {
            quickPhotosGeneration = machine.quickPhotosGeneration
        }
        if effects.contains(.selectionChanged) {
            selectionFeedbackSequence &+= 1
        }
    }

    func openMenu() {
        publish(machine.handle(.openMenu))
    }

    func openQuickPhotos() {
        publish(machine.handle(.openQuickPhotos))
    }

    func dismiss() {
        publish(machine.handle(.dismiss))
    }

    func beginShowingPhotos() {
        publish(machine.handle(.beginShowingPhotos))
    }

    func beginShowingCamera() {
        publish(machine.handle(.beginShowingCamera))
    }

    func backToMenu() {
        publish(machine.handle(.backToMenu))
    }

    func toggle(_ asset: PHAsset, capacity: Int) {
        publish(machine.handle(.toggleAsset(id: asset.localIdentifier, capacity: capacity)))
    }

    func selectionOrder(for asset: PHAsset) -> Int? {
        selectedAssetIDs.firstIndex(of: asset.localIdentifier).map { $0 + 1 }
    }

    func beginCommit(pendingCount: Int) -> AidenAttachmentPhotoCommit? {
        guard case .ready = libraryStatus else { return nil }
        let byID = Dictionary(uniqueKeysWithValues: assets.map { ($0.localIdentifier, $0) })
        let selected = selectedAssetIDs.compactMap { byID[$0] }
        guard !selected.isEmpty, selected.count == selectedAssetIDs.count else { return nil }
        let commitID = commitFence.begin()
        publish(machine.handle(.commitStarted))
        return AidenAttachmentPhotoCommit(id: commitID, assets: selected)
    }

    func finishCommit(_ id: UUID) {
        _ = commitFence.consume(id)
    }

    func reset() {
        publish(machine.handle(.reset))
        commitFence.invalidate()
    }

    @discardableResult
    func markLibraryForRefresh() -> Int {
        publish(machine.handle(.markLibraryForRefresh))
        return machine.libraryGeneration
    }

    func isCurrentLibraryLoad(_ generation: Int) -> Bool {
        machine.isCurrentLibraryLoad(generation)
    }

    func loadLibrary() async {
        guard mode == .photos else { return }
        let generation = markLibraryForRefresh()
        var authorization = PHPhotoLibrary.authorizationStatus(for: .readWrite)
        if authorization == .notDetermined {
            authorization = await PHPhotoLibrary.requestAuthorization(for: .readWrite)
        }
        guard isCurrentLibraryLoad(generation), !Task.isCancelled else { return }
        guard authorization == .authorized || authorization == .limited else {
            applyLibraryResult([], authorization: authorization, generation: generation)
            return
        }

        let options = PHFetchOptions()
        options.fetchLimit = AidenAttachmentPickerPolicy.maximumVisiblePhotos
        options.sortDescriptors = [NSSortDescriptor(key: "creationDate", ascending: false)]
        let result = PHAsset.fetchAssets(with: .image, options: options)
        var loaded: [PHAsset] = []
        loaded.reserveCapacity(result.count)
        result.enumerateObjects { asset, _, _ in loaded.append(asset) }
        applyLibraryResult(loaded, authorization: authorization, generation: generation)
    }

    func applyLibraryResult(
        _ loaded: [PHAsset],
        authorization: PHAuthorizationStatus,
        generation: Int
    ) {
        guard isCurrentLibraryLoad(generation), !Task.isCancelled else { return }
        let authorized = authorization == .authorized || authorization == .limited
        assets = authorized ? loaded : []
        publish(machine.handle(.libraryLoaded(
            generation: generation,
            assetIDs: loaded.map(\.localIdentifier),
            authorized: authorized,
            limited: authorization == .limited
        )))
    }
}

enum AidenPhotoLibraryImageLoader {
    static let maximumRequestedPixelDimension: CGFloat = 2_048

    struct PickedImage: Sendable {
        let data: Data
        let name: String
    }

    static func pickedImage(for asset: PHAsset) async throws -> PickedImage {
        let name = PHAssetResource.assetResources(for: asset).first?.originalFilename ?? "Photo.jpg"
        let options = PHImageRequestOptions()
        options.isNetworkAccessAllowed = true
        options.version = .current
        options.deliveryMode = .highQualityFormat
        options.resizeMode = .exact
        let request = AidenPhotoLibraryImageRequest()

        return try await withTaskCancellationHandler {
            try Task.checkCancellation()
            return try await withCheckedThrowingContinuation { continuation in
                request.start(
                    asset: asset,
                    name: name,
                    options: options,
                    continuation: continuation
                )
            }
        } onCancel: {
            request.cancel()
        }
    }

    static func encodedData(from image: UIImage) throws -> Data {
        let data = AidenAttachmentPreparation.hasAlpha(image)
            ? image.pngData()
            : image.jpegData(compressionQuality: 0.86)
        guard let data, !data.isEmpty else { throw AidenAttachmentPreparationError.invalidImage }
        guard data.count <= AidenAttachmentPreparation.maximumSourceImageBytes else {
            throw AidenAttachmentPreparationError.imageTooLarge
        }
        return data
    }

    static func isNonterminalDegradedResult(_ info: [AnyHashable: Any]?) -> Bool {
        (info?[PHImageResultIsDegradedKey] as? Bool) == true
            && info?[PHImageErrorKey] == nil
            && (info?[PHImageCancelledKey] as? Bool) != true
    }
}

private final class AidenPhotoLibraryImageRequest: @unchecked Sendable {
    private let manager = PHImageManager.default()
    private let lock = NSLock()
    private var requestID = PHInvalidImageRequestID
    private var continuation: CheckedContinuation<AidenPhotoLibraryImageLoader.PickedImage, Error>?
    private var isFinished = false

    func start(
        asset: PHAsset,
        name: String,
        options: PHImageRequestOptions,
        continuation: CheckedContinuation<AidenPhotoLibraryImageLoader.PickedImage, Error>
    ) {
        lock.lock()
        guard !isFinished else {
            lock.unlock()
            continuation.resume(throwing: CancellationError())
            return
        }
        self.continuation = continuation
        lock.unlock()

        // Request a bounded current rendering instead of retaining a ProRAW or
        // iCloud original before attachment validation gets a chance to run.
        let id = manager.requestImage(
            for: asset,
            targetSize: CGSize(
                width: AidenPhotoLibraryImageLoader.maximumRequestedPixelDimension,
                height: AidenPhotoLibraryImageLoader.maximumRequestedPixelDimension
            ),
            contentMode: .aspectFit,
            options: options
        ) { [weak self] image, info in
            let result: Result<AidenPhotoLibraryImageLoader.PickedImage, Error>
            if let error = info?[PHImageErrorKey] as? Error {
                result = .failure(error)
            } else if (info?[PHImageCancelledKey] as? Bool) == true {
                result = .failure(CancellationError())
            } else if AidenPhotoLibraryImageLoader.isNonterminalDegradedResult(info) {
                return
            } else if let image {
                result = Result {
                    try .init(data: AidenPhotoLibraryImageLoader.encodedData(from: image), name: name)
                }
            } else {
                result = .failure(AidenAttachmentPreparationError.invalidImage)
            }
            self?.finish(result)
        }

        lock.lock()
        if isFinished {
            lock.unlock()
            manager.cancelImageRequest(id)
        } else {
            requestID = id
            lock.unlock()
        }
    }

    func cancel() {
        finish(.failure(CancellationError()), cancellingRequest: true)
    }

    private func finish(
        _ result: Result<AidenPhotoLibraryImageLoader.PickedImage, Error>,
        cancellingRequest: Bool = false
    ) {
        lock.lock()
        guard !isFinished else {
            lock.unlock()
            return
        }
        isFinished = true
        let id = requestID
        requestID = PHInvalidImageRequestID
        let continuation = continuation
        self.continuation = nil
        lock.unlock()

        if cancellingRequest, id != PHInvalidImageRequestID {
            manager.cancelImageRequest(id)
        }
        continuation?.resume(with: result)
    }
}

struct AidenAttachmentPickerOverlay: View {
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.accessibilityReduceTransparency) private var reduceTransparency
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.horizontalSizeClass) private var horizontalSizeClass
    @Bindable var picker: AidenAttachmentPickerState
    @StateObject private var cameraController = AidenAttachmentCameraController()
    @State private var windowSize: CGSize?
    /// Explicit visual presentation machine (`chat-attachment-picker-overlay`).
    @State private var overlayMachine = AidenAttachmentOverlayMachine()
    @State private var closeTaskSlot = AidenTaskSlot<AidenAttachmentOverlayMachine.Token>()

    let attachmentCapacity: Int
    let canChoosePhotos: Bool
    let isBotChat: Bool
    let isBusy: Bool
    let attachmentButtonCenter: CGPoint?
    var composerTopY: CGFloat? = nil
    let onUnavailableBotPhotos: () -> Void
    let onChooseFiles: () -> Void
    let onCaptureCameraPhoto: (Data) -> Void
    let onCommitPhotos: () -> Void
    var onPickQuickPhoto: ((AidenQuickPhotoSelection) -> Void)? = nil

    private var renderedMode: AidenAttachmentPickerMode { overlayMachine.renderedMode }
    private var isVisuallyPresented: Bool { overlayMachine.isVisuallyPresented }

    private var activeMode: AidenAttachmentPickerMode {
        picker.mode != .closed ? picker.mode : renderedMode
    }

    private var isQuickPhotosPresentation: Bool {
        activeMode == .quickPhotos
    }

    private var showsQuickPhotosInMenu: Bool {
        onPickQuickPhoto != nil && canChoosePhotos && !isBusy && attachmentCapacity > 0
    }

    var body: some View {
        GeometryReader { proxy in
            let layout = AidenAttachmentPickerLayout.resolve(
                containerSize: proxy.size,
                windowSize: windowSize,
                mode: activeMode,
                attachmentButtonCenter: attachmentButtonCenter,
                composerTopY: composerTopY,
                widthIsRegular: horizontalSizeClass == .regular,
                includesQuickPhotos: showsQuickPhotosInMenu
            )
            let hiddenScale = isQuickPhotosPresentation
                ? (reduceMotion ? 1 : AidenQuickPhotoStripMotion.hiddenScale)
                : AidenAttachmentPickerPresentationMotion.hiddenScale
            let hiddenVerticalOffset = isQuickPhotosPresentation
                ? 0
                : AidenAttachmentPickerPresentationMotion.hiddenVerticalOffset

            ZStack(alignment: .bottomLeading) {
                if !reduceTransparency {
                    AidenQuickPhotoBackdropBlur(
                        isActive: picker.mode == .quickPhotos && isVisuallyPresented,
                        colorScheme: colorScheme,
                        reduceMotion: reduceMotion
                    )
                    .ignoresSafeArea()
                    .allowsHitTesting(false)
                }

                Button(action: dismiss) {
                    Color.black.opacity(scrimOpacity)
                        .ignoresSafeArea()
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Close attachment picker")

                if activeMode != .closed {
                    panel(size: layout.panelSize)
                        .scaleEffect(
                            isVisuallyPresented ? 1 : hiddenScale,
                            anchor: layout.scaleAnchor
                        )
                        .offset(y: isVisuallyPresented ? 0 : hiddenVerticalOffset)
                        .opacity(isVisuallyPresented ? 1 : 0)
                        .padding(.leading, layout.leadingPadding)
                        .padding(.bottom, layout.bottomPadding)
                        .animation(
                            isQuickPhotosPresentation && !reduceMotion
                                ? .spring(duration: 0.28, bounce: 0)
                                : nil,
                            value: composerTopY
                        )
                        .id(isQuickPhotosPresentation)
                        .allowsHitTesting(picker.isPresented)
                }
            }
            .animation(presentationAnimation, value: isVisuallyPresented)
        }
        .background {
            AidenWindowSizeReader { windowSize = $0 }
                .frame(width: 0, height: 0)
        }
        .aidenHaptic(.selection, trigger: picker.selectionFeedbackSequence)
        .accessibilityAddTraits(.isModal)
        .accessibilityAction(.escape, dismiss)
        .onChange(of: picker.mode, initial: true) { _, newMode in
            let wasPresented = overlayMachine.isVisuallyPresented
            let previousMode = overlayMachine.renderedMode
            var effects: [AidenAttachmentOverlayMachine.Effect] = []
            if newMode == .closed {
                let anim = presentationAnimation(for: previousMode, isPresented: false)
                withAnimation(anim) {
                    effects = overlayMachine.handle(.modeChanged(newMode, reduceMotion: reduceMotion))
                }
            } else if !wasPresented || ((previousMode == .quickPhotos) != (newMode == .quickPhotos)) {
                var resetTransaction = Transaction()
                resetTransaction.disablesAnimations = true
                withTransaction(resetTransaction) {
                    effects = overlayMachine.handle(.modeChanged(newMode, reduceMotion: reduceMotion))
                }
            } else {
                effects = overlayMachine.handle(.modeChanged(newMode, reduceMotion: reduceMotion))
            }
            for effect in effects {
                switch effect {
                case .scheduleMountReveal(let token, let mode):
                    closeTaskSlot.cancel()
                    let anim = presentationAnimation(for: mode, isPresented: true)
                    DispatchQueue.main.async {
                        withAnimation(anim) {
                            _ = overlayMachine.handle(.mountFrameArrived(token: token))
                        }
                    }
                case .scheduleCloseFinish(let token, let mode):
                    let delay: TimeInterval = if mode == .quickPhotos {
                        reduceMotion
                            ? AidenQuickPhotoStripMotion.reducedMotionCloseDuration
                            : AidenQuickPhotoStripMotion.closeDuration
                    } else {
                        reduceMotion ? 0 : AidenAttachmentPickerPresentationMotion.exitDuration
                    }
                    closeTaskSlot.start(token) {
                        if delay > 0 {
                            try? await Task.sleep(for: .seconds(delay + 0.04))
                        }
                        guard !Task.isCancelled else { return }
                        _ = overlayMachine.handle(.closeFinished(token: token))
                        closeTaskSlot.finish(token)
                    }
                }
            }
        }
        .onChange(of: scenePhase) { _, phase in
            guard phase == .active, picker.mode == .photos else { return }
            picker.markLibraryForRefresh()
            Task { await picker.loadLibrary() }
        }
    }

    private var scrimOpacity: Double {
        guard isVisuallyPresented else { return 0 }
        switch activeMode {
        case .quickPhotos:
            return reduceTransparency ? 0.34 : 0.18
        case .menu:
            return 0.08
        case .camera, .photos:
            return 0.2
        case .closed:
            return 0
        }
    }

    private var presentationAnimation: Animation? {
        presentationAnimation(for: activeMode, isPresented: isVisuallyPresented)
    }

    private func presentationAnimation(for mode: AidenAttachmentPickerMode, isPresented: Bool) -> Animation? {
        if mode == .quickPhotos {
            return isPresented
                ? AidenQuickPhotoStripMotion.openAnimation(reduceMotion: reduceMotion)
                : AidenQuickPhotoStripMotion.closeAnimation(reduceMotion: reduceMotion)
        }
        return AidenAttachmentPickerPresentationMotion.transition(
            isPresented: isPresented,
            reduceMotion: reduceMotion
        )
    }

    private func panel(size: CGSize) -> some View {
        let cornerRadius: CGFloat = isQuickPhotosPresentation
            ? AidenQuickPhotoStripMotion.stripCornerRadius
            : AidenRadius.composer

        return ZStack {
            if activeMode == .menu {
                menuPanel.transition(panelContentTransition)
            }
            if activeMode == .photos {
                photoPanel.transition(panelContentTransition)
            }
            if activeMode == .camera {
                AidenAttachmentCameraPanel(
                    controller: cameraController,
                    onBack: { animate { picker.backToMenu() } },
                    onCaptured: onCaptureCameraPhoto
                )
                .transition(panelContentTransition)
            }
            if activeMode == .quickPhotos {
                AidenQuickPhotoStripView { selection in
                    onPickQuickPhoto?(selection)
                }
                .id(picker.quickPhotosGeneration)
                .accessibilityLabel("Quick recent photos")
            }
        }
        .frame(width: size.width, height: size.height)
        .modifier(AidenAttachmentPanelSurface(
            cornerRadius: cornerRadius,
            reduceTransparency: reduceTransparency
        ))
        .clipShape(RoundedRectangle(cornerRadius: cornerRadius, style: .continuous))
    }

    private var panelContentTransition: AnyTransition {
        .opacity
    }

    private var imageDisabledReason: String? {
        guard !isBusy else { return nil }
        if attachmentCapacity <= 0 {
            return String(localized: "Attachment limit reached.")
        }
        if !canChoosePhotos && !isBotChat {
            return String(localized: "This model cannot read images, so Photos and Camera are off.")
        }
        return nil
    }

    private var menuPanel: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: AidenSpacing.m) {
                HStack(spacing: AidenSpacing.s) {
                    Text("Add")
                        .aidenType(.rowTitle)
                        .fontWeight(.semibold)
                        .foregroundStyle(palette.foreground)
                        .accessibilityAddTraits(.isHeader)
                    Spacer(minLength: 0)
                    Button(action: dismiss) {
                        Image(systemName: "xmark")
                            .aidenType(.control)
                            .fontWeight(.semibold)
                            .foregroundStyle(palette.secondary)
                            .frame(width: AidenSettingsTokens.minimumHitSize, height: AidenSettingsTokens.minimumHitSize)
                            .contentShape(Circle())
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel("Close")
                }

                if showsQuickPhotosInMenu {
                    // Permission-free system picker strip: never touches PHAsset or raises a permission prompt.
                    AidenQuickPhotoStripView { selection in
                        onPickQuickPhoto?(selection)
                    }
                    .frame(height: 108)
                    .clipShape(RoundedRectangle(cornerRadius: AidenRadius.control, style: .continuous))
                    .accessibilityLabel("Recent photos")
                }

                VStack(spacing: 0) {
                    attachmentMenuRow(
                        title: "Photos",
                        systemImage: "photo.on.rectangle.angled",
                        enabled: imageMenuIsEnabled
                    ) {
                        openImageChoice { picker.beginShowingPhotos() }
                        if canChoosePhotos {
                            Task { await picker.loadLibrary() }
                        }
                    }

                    Divider().padding(.leading, 48)

                    attachmentMenuRow(
                        title: "Camera",
                        systemImage: "camera",
                        enabled: imageMenuIsEnabled
                    ) {
                        openImageChoice { picker.beginShowingCamera() }
                    }

                    Divider().padding(.leading, 48)

                    attachmentMenuRow(
                        title: "Files",
                        systemImage: "paperclip",
                        enabled: !isBusy
                    ) {
                        dismiss()
                        onChooseFiles()
                    }
                }
                .background(palette.raised, in: RoundedRectangle(cornerRadius: AidenRadius.card, style: .continuous))

                if let reason = imageDisabledReason {
                    Text(reason)
                        .aidenType(.footnote)
                        .foregroundStyle(palette.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                        .padding(.horizontal, AidenSpacing.xs)
                }
            }
            .padding(.horizontal, AidenSpacing.l)
            .padding(.top, AidenSpacing.m)
            .padding(.bottom, AidenSpacing.l)
        }
        .scrollBounceBehavior(.basedOnSize)
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Add attachment")
    }

    private func attachmentMenuRow(
        title: LocalizedStringKey,
        systemImage: String,
        enabled: Bool,
        action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            HStack(spacing: AidenSpacing.m) {
                Image(systemName: systemImage)
                    .aidenType(.rowTitle)
                    .foregroundStyle(enabled ? palette.foreground : palette.secondary)
                    .frame(width: 24, alignment: .center)
                    .accessibilityHidden(true)

                Text(title)
                    .aidenType(.rowTitle)
                    .foregroundStyle(enabled ? palette.foreground : palette.secondary)
                Spacer(minLength: 0)
            }
            .padding(.horizontal, AidenSpacing.l)
            .frame(maxWidth: .infinity, minHeight: 54, alignment: .leading)
            .contentShape(Rectangle())
        }
        .buttonStyle(AidenTextRowButtonStyle())
        .disabled(!enabled)
        .accessibilityHint(enabled ? "" : (imageDisabledReason ?? "Reconnect to your computer to use this attachment option"))
    }

    private var photoPanel: some View {
        ZStack(alignment: .bottom) {
            photoGrid

            LinearGradient(
                colors: [.clear, .black.opacity(0.42)],
                startPoint: .center,
                endPoint: .bottom
            )
            .allowsHitTesting(false)

            HStack(spacing: 12) {
                Button { animate { picker.backToMenu() } } label: {
                    Image(systemName: "chevron.left")
                        .font(.body.weight(.semibold))
                        .foregroundStyle(.white)
                        .frame(width: 46, height: 46)
                        .background(controlBackground, in: Circle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Back to attachment choices")

                Spacer()

                Button(action: onCommitPhotos) {
                    Text(confirmLabel)
                        .font(.subheadline.weight(.semibold))
                        .foregroundStyle(
                            picker.selectedAssetIDs.isEmpty ? .white.opacity(0.58) : palette.onFillAccent
                        )
                        .padding(.horizontal, 18)
                        .frame(minHeight: 46)
                        .background(
                            picker.selectedAssetIDs.isEmpty ? controlBackground : palette.fillAccent,
                            in: Capsule()
                        )
                        .aidenAnimation(.choose, value: confirmLabel)
                }
                .buttonStyle(.plain)
                .disabled(picker.selectedAssetIDs.isEmpty || isBusy || picker.libraryStatus == .loading)
            }
            .padding(.horizontal, 25)
            .padding(.bottom, 25)

            if case .ready(limited: true) = picker.libraryStatus {
                Button("Manage Access") { openSettings() }
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.white)
                    .padding(.horizontal, 12)
                    .frame(height: 36)
                    .background(.black.opacity(0.54), in: Capsule())
                    .padding(14)
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topTrailing)
            }
        }
    }

    @ViewBuilder
    private var photoGrid: some View {
        switch picker.libraryStatus {
        case .ready:
            GeometryReader { proxy in
                let spacing = AidenAttachmentPickerLayout.photoGridSpacing
                let cellSide = AidenAttachmentPickerLayout.photoCellSide(panelWidth: proxy.size.width)
                ScrollView {
                    LazyVGrid(
                        columns: Array(
                            repeating: GridItem(.fixed(cellSide), spacing: spacing),
                            count: AidenAttachmentPickerLayout.photoColumnCount
                        ),
                        spacing: spacing
                    ) {
                        ForEach(picker.assets, id: \.localIdentifier) { asset in
                            photoCell(asset, side: cellSide)
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.bottom, 104)
                }
                .scrollIndicators(.hidden)
                .accessibilityLabel("Recent photos")
            }
        case .loading, .idle:
            GeometryReader { proxy in
                let spacing = AidenAttachmentPickerLayout.photoGridSpacing
                let cellSide = AidenAttachmentPickerLayout.photoCellSide(panelWidth: proxy.size.width)
                LazyVGrid(
                    columns: Array(
                        repeating: GridItem(.fixed(cellSide), spacing: spacing),
                        count: AidenAttachmentPickerLayout.photoColumnCount
                    ),
                    spacing: spacing
                ) {
                    ForEach(0..<15, id: \.self) { _ in
                        AidenAttachmentSkeletonBlock(
                            width: cellSide,
                            height: cellSide,
                            radius: 2,
                            reduceMotion: reduceMotion
                        )
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .accessibilityElement(children: .ignore)
                .accessibilityLabel("Loading recent photos")
            }
        case .empty:
            placeholder {
                Image(systemName: "photo.on.rectangle")
                    .font(.title2)
                Text("No photos are available.")
            }
        case .denied:
            placeholder {
                Image(systemName: "photo.badge.exclamationmark")
                    .font(.title2)
                Text("Photo access is off")
                    .font(.headline)
                Text("Allow access in Settings to browse recent photos here.")
                    .font(.caption)
                    .multilineTextAlignment(.center)
                    .foregroundStyle(palette.secondary)
                Button("Open Settings") { openSettings() }
                    .buttonStyle(AidenCapsuleButtonStyle(kind: .primary))
            }
        }
    }

    private func photoCell(_ asset: PHAsset, side: CGFloat) -> some View {
        let order = picker.selectionOrder(for: asset)
        return Button {
            animate { picker.toggle(asset, capacity: attachmentCapacity) }
        } label: {
            AidenPhotoAssetThumbnail(asset: asset, targetDimension: side)
                .frame(width: side, height: side)
                .clipped()
                .overlay(alignment: .bottomTrailing) {
                    if let order {
                        Text("\(order)")
                            .font(.caption.weight(.bold))
                            .monospacedDigit()
                            .foregroundStyle(palette.onFillAccent)
                            .frame(width: 24, height: 24)
                            .background(palette.fillAccent, in: Circle())
                            .padding(5)
                            .transition(.scale(scale: 0.45).combined(with: .opacity))
                    }
                }
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .frame(width: side, height: side)
        .accessibilityLabel("Photo")
        .accessibilityValue(order.map { "Selected, number \($0)" } ?? "Not selected")
        .accessibilityAddTraits(order == nil ? [] : .isSelected)
    }

    private func placeholder<Content: View>(@ViewBuilder content: () -> Content) -> some View {
        VStack(spacing: 10, content: content)
            .foregroundStyle(palette.foreground)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .padding(32)
    }

    private var imageMenuIsEnabled: Bool {
        !isBusy && attachmentCapacity > 0 && (canChoosePhotos || isBotChat)
    }

    private var confirmLabel: String {
        picker.selectedAssetIDs.isEmpty
            ? "Select Photos"
            : AidenAttachmentPickerPolicy.confirmationLabel(count: picker.selectedAssetIDs.count)
    }

    private var controlBackground: Color {
        .black.opacity(0.54)
    }

    private func openImageChoice(_ action: () -> Void) {
        if isBotChat && !canChoosePhotos {
            dismiss()
            onUnavailableBotPhotos()
        } else {
            animate(action)
        }
    }

    private func dismiss() {
        picker.dismiss()
    }

    private func animate(_ changes: () -> Void) {
        withAidenMotion(.change, reduceMotion: reduceMotion, changes)
    }

    private func openSettings() {
        guard let url = URL(string: UIApplication.openSettingsURLString) else { return }
        UIApplication.shared.open(url)
    }
}

private struct AidenAttachmentSkeletonBlock: View {
    @Environment(\.aidenPalette) private var palette

    let width: CGFloat?
    let height: CGFloat
    let radius: CGFloat
    let reduceMotion: Bool

    var body: some View {
        RoundedRectangle(cornerRadius: radius, style: .continuous)
            .fill(palette.raised)
            .frame(width: width, height: height)
            .opacity(reduceMotion ? 0.78 : 1)
            .accessibilityHidden(true)
    }
}

/// How far the attachments being sent to the Mac have got: which one of the
/// batch is going, and the share of its bytes already sent.
struct AidenUploadProgress: Equatable, Sendable {
    let index: Int
    let count: Int
    var fraction: Double

    /// The whole batch, 0 to 1.
    var overall: Double {
        guard count > 0 else { return 0 }
        return min(1, max(0, (Double(index) + min(1, max(0, fraction))) / Double(count)))
    }

    var percent: Int { Int((overall * 100).rounded(.down)) }

    /// "Sending" or "Sending 2 of 3".
    var title: String {
        count > 1 ? String(localized: "Sending \(index + 1) of \(count)") : String(localized: "Sending")
    }

    /// The same batch with the current upload at `fraction`, or nil when that
    /// would not move the bar by a whole percent (the delegate reports often).
    func advanced(to fraction: Double) -> Self? {
        var next = self
        next.fraction = fraction
        return next.percent > percent || (fraction >= 1 && self.fraction < 1) ? next : nil
    }
}

struct AidenPendingAttachmentCard: View {
    @Environment(\.aidenPalette) private var palette
    let attachment: AidenAttachmentReference
    let loadImageData: () async -> Data?
    let onRemove: () -> Void
    @State private var image: UIImage?

    init(
        attachment: AidenAttachmentReference,
        initialImage: UIImage? = nil,
        loadImageData: @escaping () async -> Data?,
        onRemove: @escaping () -> Void
    ) {
        self.attachment = attachment
        self.loadImageData = loadImageData
        self.onRemove = onRemove
        _image = State(initialValue: initialImage)
    }

    var body: some View {
        Group {
            if attachment.kind == .image {
                ZStack {
                    palette.raised
                    if let image {
                        Image(uiImage: image)
                            .resizable()
                            .scaledToFill()
                    } else {
                        Image(systemName: "photo")
                            .font(.title3)
                            .foregroundStyle(palette.secondary)
                    }
                }
                .frame(
                    width: AidenAttachmentCardMetrics.imageSide,
                    height: AidenAttachmentCardMetrics.imageSide
                )
                .clipShape(RoundedRectangle(cornerRadius: AidenAttachmentCardMetrics.cornerRadius, style: .continuous))
            } else {
                VStack(alignment: .leading, spacing: 5) {
                    Image(systemName: "doc.text.fill")
                        .font(.callout)
                    Spacer(minLength: 0)
                    Text(attachment.name)
                        .font(.caption2.weight(.medium))
                        .lineLimit(2)
                }
                .foregroundStyle(palette.foreground)
                .padding(9)
                .frame(
                    width: AidenAttachmentCardMetrics.fileWidth,
                    height: AidenAttachmentCardMetrics.fileHeight,
                    alignment: .leading
                )
                .background(
                    palette.raised,
                    in: RoundedRectangle(cornerRadius: AidenAttachmentCardMetrics.cornerRadius, style: .continuous)
                )
            }
        }
        .overlay(alignment: .topTrailing) {
            AidenAttachmentCardRemoveButton(
                accessibilityLabel: String(localized: "Remove \(attachment.name)"),
                action: onRemove
            )
        }
        .accessibilityElement(children: .contain)
        .task(id: attachment.id) {
            guard attachment.kind == .image, image == nil else { return }
            guard let data = await loadImageData(), !Task.isCancelled else { return }
            image = await AidenPickedPhotoItemLoader.makeThumbnailAsync(from: data) ?? UIImage(data: data)
        }
    }
}

private struct AidenPhotoAssetThumbnail: View {
    @Environment(\.displayScale) private var displayScale
    private static let imageManager = PHCachingImageManager()

    let asset: PHAsset
    let targetDimension: CGFloat
    @State private var machine = AidenPhotoThumbnailMachine()
    @State private var image: UIImage?
    @State private var requestID: PHImageRequestID = PHInvalidImageRequestID

    var body: some View {
        ZStack {
            Color.black.opacity(0.12)
            if let image {
                Image(uiImage: image)
                    .resizable()
                    .scaledToFill()
            }
        }
        .onAppear { dispatch(.appear(assetID: asset.localIdentifier)) }
        .onDisappear { dispatch(.disappear) }
        .onChange(of: asset.localIdentifier) { _, newID in
            dispatch(.assetChanged(assetID: newID))
        }
    }

    private func dispatch(_ event: AidenPhotoThumbnailMachine.Event) {
        for effect in machine.handle(event) {
            switch effect {
            case .cancelRequest:
                if requestID != PHInvalidImageRequestID {
                    Self.imageManager.cancelImageRequest(requestID)
                    requestID = PHInvalidImageRequestID
                }
            case .clearImage:
                image = nil
            case .startRequest(_, let token):
                let options = PHImageRequestOptions()
                options.deliveryMode = .highQualityFormat
                options.resizeMode = .exact
                options.isNetworkAccessAllowed = true
                let pixelDimension = max(1, ceil(targetDimension * displayScale))
                requestID = Self.imageManager.requestImage(
                    for: asset,
                    targetSize: CGSize(width: pixelDimension, height: pixelDimension),
                    contentMode: .aspectFill,
                    options: options
                ) { result, info in
                    let wasCancelled = (info?[PHImageCancelledKey] as? Bool) == true
                    let error = info?[PHImageErrorKey] as? Error
                    guard !wasCancelled else { return }
                    Task { @MainActor in
                        let succeeded = error == nil && result != nil
                        _ = machine.handle(.completed(token: token, succeeded: succeeded))
                        if case .loaded = machine.state, let result {
                            image = result
                        }
                    }
                }
            }
        }
    }
}

private struct AidenAttachmentPanelSurface: ViewModifier {
    @Environment(\.aidenPalette) private var palette
    let cornerRadius: CGFloat
    let reduceTransparency: Bool

    private var shape: RoundedRectangle {
        RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
    }

    @ViewBuilder
    func body(content: Content) -> some View {
        if reduceTransparency {
            content.background(palette.raised, in: shape)
        } else {
            content.glassEffect(.regular, in: shape)
        }
    }
}
