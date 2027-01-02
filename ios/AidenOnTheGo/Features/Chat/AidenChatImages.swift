import Accessibility
import CryptoKit
import ImageIO
import Photos
import SwiftUI
import UIKit

struct AidenAttachmentGallerySelection: Identifiable {
    let id: String
}

/// What lies behind an inline picture: seen through transparent pixels and
/// while loading. Transparent dark-ink PNGs (diagrams, signatures) get a pale
/// paper surface in dark mode so their strokes never vanish.
struct AidenInlineImageBacking: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.aidenPalette) private var palette
    var hasDarkInk = false

    var body: some View {
        if hasDarkInk {
            colorScheme == .dark ? Color(white: 0.96) : Color(.systemBackground)
        } else {
            palette.raised
        }
    }
}

/// Lays out inline images using `AidenJustifiedImageRows`, each tile at its
/// computed natural-aspect frame.
struct AidenJustifiedImagesLayout: Layout {
    let aspects: [CGFloat]
    var alignment: Alignment = .leading
    var loneMaxHeight: CGFloat = AidenJustifiedImageRows.singleMaxHeight

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let width = max(0, proposal.width ?? 360)
        let rows = AidenJustifiedImageRows(
            aspects: aspects,
            width: width,
            loneMaxHeight: loneMaxHeight,
            alignment: alignment
        )
        return CGSize(width: width, height: rows.height)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        let rows = AidenJustifiedImageRows(
            aspects: aspects,
            width: bounds.width,
            loneMaxHeight: loneMaxHeight,
            alignment: alignment
        )
        for (index, subview) in subviews.enumerated() {
            guard bounds.width > 0, index < rows.frames.count else {
                subview.place(at: bounds.origin, proposal: .zero)
                continue
            }
            let frame = rows.frames[index]
            subview.place(
                at: CGPoint(x: bounds.minX + frame.minX, y: bounds.minY + frame.minY),
                proposal: ProposedViewSize(frame.size)
            )
        }
    }
}

/// Inline natural-aspect justified image(s) with hairline borders, dark-ink
/// backing, Copy/Save/Share context menus, `+N` overflow badge, and a
/// Photos-style full-screen media viewer.
struct AidenMessageImageAttachmentsView: View {
    @Environment(AidenHapticCenter.self) private var haptics
    @Environment(\.openURL) private var openURL
    let attachments: [AidenMessageAttachment]
    let edge: AidenMessageMediaEdge
    let loadData: (AidenMessageAttachment) async -> Data?
    /// Only this attachment plays the arrival reveal; the others draw as usual.
    var revealAttachmentID: String? = nil
    var onArrivalRevealed: (() -> Void)? = nil
    /// Attachment IDs just sent by the user, which play the calm sent-photo
    /// arrival transition (`aidenSentImageArrival`).
    var sentArrivalIDs: Set<String> = []
    var onSentArrivalCompleted: ((String) -> Void)? = nil

    @State private var gallerySelection: AidenAttachmentGallerySelection?
    @State private var loadedAspects: [String: CGFloat] = [:]
    @State private var loadedImages: [String: UIImage] = [:]
    @State private var darkInkIDs: Set<String> = []
    @State private var layoutWidth: CGFloat = 360
    @State private var saver = AidenGallerySaver()
    @State private var showsPhotoSettingsRecovery = false
    @State private var hapticScope = UUID()

    var body: some View {
        let visibleCount = AidenJustifiedImageRows.visibleCount(for: attachments.count)
        let overflowCount = AidenJustifiedImageRows.overflowCount(for: attachments.count)
        let visible = Array(attachments.prefix(visibleCount))
        let aspects = visible.map { loadedAspects[$0.id] ?? 1 }
        let corners = AidenJustifiedImageRows.corners(aspects: aspects, width: layoutWidth)

        AidenJustifiedImagesLayout(aspects: aspects, alignment: edge.alignment) {
            ForEach(Array(visible.enumerated()), id: \.element.id) { index, attachment in
                let shape = AidenJustifiedImageRows.tileShape(for: corners[index])
                let tileOverflow = overflowCount > 0 && index == visibleCount - 1 ? overflowCount : 0
                tileView(
                    attachment: attachment,
                    index: index,
                    total: attachments.count,
                    overflowCount: tileOverflow,
                    shape: shape
                )
            }
        }
        .frame(maxWidth: 360, alignment: edge.alignment)
        .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { width in
            if width > 1, abs(width - layoutWidth) > 0.5 {
                layoutWidth = width
            }
        }
        .onChange(of: attachments.map(\.id)) { _, ids in
            let valid = Set(ids)
            loadedAspects = loadedAspects.filter { valid.contains($0.key) }
            loadedImages = loadedImages.filter { valid.contains($0.key) }
            darkInkIDs = darkInkIDs.intersection(valid)
        }
        .onAppear { haptics.activate(scope: hapticScope) }
        .onDisappear { haptics.deactivate(scope: hapticScope) }
        .fullScreenCover(item: $gallerySelection) { selection in
            AidenAttachmentGalleryView(
                attachments: attachments,
                initialAttachmentID: selection.id,
                loadData: loadData
            )
        }
        .alert("Photos Access Needed", isPresented: $showsPhotoSettingsRecovery) {
            Button("Not Now", role: .cancel) {}
            Button("Open Settings") {
                guard let settingsURL = URL(string: UIApplication.openSettingsURLString) else { return }
                openURL(settingsURL)
            }
        } message: {
            Text("Allow Aiden On The Go to add images in Settings, then try again.")
        }
    }

    private func tileView(
        attachment: AidenMessageAttachment,
        index: Int,
        total: Int,
        overflowCount: Int,
        shape: UnevenRoundedRectangle
    ) -> some View {
        let isSingle = total == 1
        let image = loadedImages[attachment.id]
        return Button {
            openGallery(at: index)
        } label: {
            ZStack {
                AidenInlineImageBacking(hasDarkInk: darkInkIDs.contains(attachment.id))
                AidenAttachmentThumbnailView(
                    attachment: attachment,
                    loadData: loadData,
                    contentMode: isSingle ? .fit : .fill,
                    showsBackground: false,
                    imageCornerRadius: 0,
                    imageAlignment: .center,
                    revealsArrival: attachment.id == revealAttachmentID,
                    onArrivalRevealed: onArrivalRevealed,
                    onImageLoaded: { decoded in
                        recordLoadedImage(decoded, for: attachment.id)
                    }
                )
                if overflowCount > 0 {
                    ZStack {
                        Color.black.opacity(0.42)
                        Text("+\(overflowCount)")
                            .font(.title3.weight(.semibold))
                            .monospacedDigit()
                            .lineLimit(1)
                            .minimumScaleFactor(0.75)
                            .dynamicTypeSize(...DynamicTypeSize.accessibility1)
                            .foregroundStyle(.white)
                            .padding(.horizontal, 8)
                    }
                    .allowsHitTesting(false)
                    .accessibilityHidden(true)
                }
            }
            .clipShape(shape)
            .overlay {
                shape
                    .strokeBorder(Color(.separator).opacity(0.6), lineWidth: 0.5)
                    .allowsHitTesting(false)
            }
            .contentShape(shape)
        }
        .buttonStyle(.plain)
        .aidenSentImageArrival(active: sentArrivalIDs.contains(attachment.id)) {
            onSentArrivalCompleted?(attachment.id)
        }
        .contentShape(.contextMenuPreview, shape)
        .contextMenu {
            Button {
                openGallery(at: index)
            } label: {
                Label("Open", systemImage: "arrow.up.left.and.arrow.down.right")
            }
            if let image {
                Divider()
                Button {
                    UIPasteboard.general.image = image
                    haptics.play(.selection, scope: hapticScope)
                    AccessibilityNotification.Announcement("Copied Image").post()
                } label: {
                    Label("Copy Image", systemImage: "doc.on.doc")
                }
                Button {
                    saveSingle(attachment)
                } label: {
                    Label("Save to Photos", systemImage: "square.and.arrow.down")
                }
                Button {
                    AidenLinkOpener.presentShareSheet(items: [image])
                } label: {
                    Label("Share…", systemImage: "square.and.arrow.up")
                }
            }
        }
        .accessibilityLabel(tileAccessibilityLabel(attachment: attachment, index: index, total: total, overflowCount: overflowCount))
        .accessibilityHint("Double-tap to open the image viewer")
    }

    private func tileAccessibilityLabel(
        attachment: AidenMessageAttachment,
        index: Int,
        total: Int,
        overflowCount: Int
    ) -> String {
        if total == 1 {
            return "Image attachment, \(attachment.name)"
        }
        let base = "Image \(index + 1) of \(total), \(attachment.name)"
        return overflowCount > 0 ? "\(base), plus \(overflowCount) more" : base
    }

    private func recordLoadedImage(_ image: UIImage, for id: String) {
        loadedImages[id] = image
        if image.size.width > 0, image.size.height > 0 {
            let aspect = image.size.width / image.size.height
            if abs((loadedAspects[id] ?? 0) - aspect) > 0.005 {
                var transaction = Transaction()
                transaction.disablesAnimations = true
                withTransaction(transaction) {
                    loadedAspects[id] = aspect
                }
            }
        }
        Task.detached(priority: .utility) {
            let isDark = AidenAttachmentImageDecoding.hasDarkTransparentInk(image)
            guard isDark else { return }
            await MainActor.run {
                darkInkIDs.insert(id)
            }
        }
    }

    private func saveSingle(_ attachment: AidenMessageAttachment) {
        saver.save {
            try await AidenPhotoLibrarySaving.save(attachments: [attachment], loadData: loadData)
        } onEnd: { ending, message, saveID in
            AccessibilityNotification.Announcement(message).post()
            if ending == .denied { showsPhotoSettingsRecovery = true }
            let haptic: AidenHapticEvent = switch ending {
            case .saved: .success
            case .denied: .warning
            case .failed: .error
            }
            haptics.play(haptic, scope: hapticScope, dedupeKey: "inline-photo-save:\(saveID.uuidString)")
        }
    }

    private func openGallery(at index: Int) {
        guard attachments.indices.contains(index) else { return }
        gallerySelection = AidenAttachmentGallerySelection(id: attachments[index].id)
    }
}

struct AidenAttachmentThumbnailView: View {
    enum LoadState {
        case loading
        case image(UIImage)
        case failed
    }

    @Environment(\.aidenPalette) private var palette
    let attachment: AidenMessageAttachment
    let loadData: (AidenMessageAttachment) async -> Data?
    let contentMode: ContentMode
    var showsBackground = true
    var imageCornerRadius: CGFloat = 0
    var imageAlignment: Alignment = .center
    var revealsArrival = false
    var onArrivalRevealed: (() -> Void)? = nil
    var onImageLoaded: ((UIImage) -> Void)? = nil
    @State private var state: LoadState = .loading

    var body: some View {
        ZStack {
            if showsBackground {
                palette.raised
            }
            switch state {
            case .loading:
                ProgressView()
                    .controlSize(.small)
                    .accessibilityLabel("Loading \(attachment.name)")
            case .image(let image):
                Image(uiImage: image)
                    .resizable()
                    .aspectRatio(contentMode: contentMode)
                    .aidenImageArrivalReveal(revealsArrival) { onArrivalRevealed?() }
                    .clipShape(RoundedRectangle(
                        cornerRadius: imageCornerRadius,
                        style: .continuous
                    ))
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: imageAlignment)
            case .failed:
                VStack(spacing: 6) {
                    Image(systemName: "photo.badge.exclamationmark")
                    Text("Open to retry")
                }
                .font(.caption)
                .foregroundStyle(palette.secondary)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .accessibilityLabel("Open \(attachment.name) to retry")
            }
        }
        .clipped()
        .task {
            state = .loading
            guard let data = await loadData(attachment), !Task.isCancelled,
                  let image = await AidenAttachmentImageDecoding.thumbnail(
                      data: data,
                      maximumPixelSize: 960
                  ),
                  !Task.isCancelled
            else {
                if !Task.isCancelled { state = .failed }
                return
            }
            state = .image(image)
            onImageLoaded?(image)
        }
    }
}

/// Smooth arrival transition for user-sent inline photos: rises subtly from the
/// composer edge and settles onto `AidenMotion.settle`, or cross-fades cleanly
/// under `aidenReduceMotion`.
extension View {
    func aidenSentImageArrival(
        active: Bool,
        onComplete: (() -> Void)? = nil
    ) -> some View {
        modifier(AidenSentImageArrivalModifier(active: active, onComplete: onComplete))
    }
}

private struct AidenSentImageArrivalModifier: ViewModifier {
    @Environment(\.aidenReduceMotion) private var reduceMotion
    let active: Bool
    let onComplete: (() -> Void)?
    @State private var settled: Bool

    init(active: Bool, onComplete: (() -> Void)?) {
        self.active = active
        self.onComplete = onComplete
        _settled = State(initialValue: !active)
    }

    func body(content: Content) -> some View {
        content
            .opacity(settled ? 1 : 0)
            .scaleEffect(settled || reduceMotion ? 1 : 0.92, anchor: .bottomTrailing)
            .offset(y: settled || reduceMotion ? 0 : 16)
            .onAppear {
                guard active, !settled else { return }
                withAidenMotion(reduceMotion ? .fade : .settle, reduceMotion: reduceMotion) {
                    settled = true
                }
                onComplete?()
            }
            .onChange(of: active) { _, nowActive in
                if !nowActive { settled = true }
            }
    }
}

struct AidenAttachmentGalleryView: View {
    @Environment(\.dismiss) private var dismiss
    @Environment(\.openURL) private var openURL
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(AidenHapticCenter.self) private var haptics
    let attachments: [AidenMessageAttachment]
    let loadData: (AidenMessageAttachment) async -> Data?
    @State private var selectedID: String
    @State private var saver = AidenGallerySaver()
    @State private var showsPhotoSettingsRecovery = false
    @State private var hapticScope = UUID()
    @State private var showsChrome = true
    @State private var isZoomed = false
    @GestureState private var activeDismissDrag: CGSize? = nil
    @State private var snapBackDragOffset: CGSize = .zero
    @State private var isDismissingWithFade = false
    @State private var copyToastMessage: String?
    @State private var copyToastTask: Task<Void, Never>?
    @State private var loadedImagesByID: [String: UIImage] = [:]

    init(
        attachments: [AidenMessageAttachment],
        initialAttachmentID: String,
        loadData: @escaping (AidenMessageAttachment) async -> Data?
    ) {
        self.attachments = Array(attachments.prefix(20))
        self.loadData = loadData
        _selectedID = State(initialValue: initialAttachmentID)
    }

    var body: some View {
        GeometryReader { proxy in
            let dragModel = AidenMediaDismissDrag(screenHeight: proxy.size.height)
            let rawOffset = isZoomed ? .zero : (activeDismissDrag ?? snapBackDragOffset)
            let isDraggingToDismiss = !isZoomed && (activeDismissDrag != nil || snapBackDragOffset != .zero)
            let dragDistance = max(0, rawOffset.height)
            let backdropAlpha = isDismissingWithFade ? 0 : (isDraggingToDismiss ? dragModel.backdropAlpha(at: dragDistance) : 1)
            let contentScale = isDraggingToDismiss && !reduceMotion ? dragModel.scale(at: dragDistance) : 1
            let contentOpacity = isDismissingWithFade ? 0 : (isDraggingToDismiss && reduceMotion ? backdropAlpha : 1)
            let contentCornerRadius = isDraggingToDismiss && !reduceMotion
                ? dragModel.cornerRadius(at: dragDistance, toward: AidenRadius.control)
                : 0

            ZStack {
                Color.black
                    .opacity(backdropAlpha)
                    .ignoresSafeArea()

                TabView(selection: $selectedID) {
                    ForEach(attachments) { attachment in
                        AidenFullSizeAttachmentView(
                            attachment: attachment,
                            loadData: loadData,
                            isActive: isNearSelection(attachment),
                            isSelected: attachment.id == selectedID,
                            onSingleTap: {
                                withAidenMotion(.fade, reduceMotion: reduceMotion) {
                                    showsChrome.toggle()
                                }
                            },
                            onZoomChange: { zoomed in
                                if attachment.id == selectedID {
                                    isZoomed = zoomed
                                }
                            },
                            onImageLoaded: { image in
                                if isNearSelection(attachment) {
                                    loadedImagesByID[attachment.id] = image
                                }
                            }
                        )
                        .tag(attachment.id)
                    }
                }
                .tabViewStyle(.page(indexDisplayMode: attachments.count > 1 && showsChrome && !isDraggingToDismiss ? .always : .never))
                .scrollDisabled(isDraggingToDismiss)
                .clipShape(RoundedRectangle(cornerRadius: contentCornerRadius, style: .continuous))
                .scaleEffect(contentScale)
                .offset(
                    x: isDraggingToDismiss && !reduceMotion ? rawOffset.width : 0,
                    y: isDraggingToDismiss && !reduceMotion ? dragDistance : 0
                )
                .opacity(contentOpacity)
                .simultaneousGesture(dismissDragGesture(screenHeight: proxy.size.height))

                if showsChrome && !isDraggingToDismiss && !isDismissingWithFade {
                    chromeOverlay
                        .transition(.opacity)
                }
            }
            .overlay(alignment: .bottom) {
                if let toastMessage = copyToastMessage ?? saver.toastMessage {
                    Text(toastMessage)
                        .font(.subheadline.weight(.medium))
                        .foregroundStyle(.white)
                        .padding(.horizontal, 14)
                        .padding(.vertical, 10)
                        .background(.ultraThinMaterial, in: Capsule())
                        .padding(.bottom, 44)
                        .transition(.opacity)
                        .accessibilityAddTraits(.isStaticText)
                }
            }
        }
        .preferredColorScheme(.dark)
        .statusBarHidden(!showsChrome)
        .accessibilityAction(.escape) { closeViewer() }
        .onChange(of: selectedID) { _, _ in
            isZoomed = false
            snapBackDragOffset = .zero
            pruneDistantImages()
        }
        .onChange(of: isZoomed) { _, zoomed in
            if zoomed { snapBackDragOffset = .zero }
        }
        .alert("Photos Access Needed", isPresented: $showsPhotoSettingsRecovery) {
            Button("Not Now", role: .cancel) {}
            Button("Open Settings") {
                guard let settingsURL = URL(string: UIApplication.openSettingsURLString) else { return }
                openURL(settingsURL)
            }
        } message: {
            Text("Allow Aiden On The Go to add images in Settings, then try again.")
        }
        .onAppear { haptics.activate(scope: hapticScope) }
        .onDisappear {
            copyToastTask?.cancel()
            loadedImagesByID.removeAll()
            haptics.deactivate(scope: hapticScope)
        }
    }

    private var chromeOverlay: some View {
        VStack(spacing: 0) {
            HStack(spacing: 12) {
                Button {
                    closeViewer()
                } label: {
                    Text("Done")
                        .font(.body.weight(.semibold))
                        .foregroundStyle(.white)
                        .lineLimit(1)
                        .minimumScaleFactor(0.75)
                        .dynamicTypeSize(...DynamicTypeSize.accessibility1)
                        .padding(.horizontal, 14)
                        .frame(minWidth: 44, minHeight: 44)
                        .background(.black.opacity(0.45), in: Capsule())
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Done")

                Spacer(minLength: 8)

                Text(positionLabel)
                    .font(.subheadline.weight(.semibold))
                    .monospacedDigit()
                    .foregroundStyle(.white)
                    .lineLimit(1)
                    .minimumScaleFactor(0.75)
                    .dynamicTypeSize(...DynamicTypeSize.accessibility1)
                    .padding(.horizontal, 12)
                    .padding(.vertical, 8)
                    .background(.black.opacity(0.45), in: Capsule())

                Spacer(minLength: 8)

                HStack(spacing: 8) {
                    Button {
                        shareSelectedImage()
                    } label: {
                        Image(systemName: "square.and.arrow.up")
                            .font(.body.weight(.semibold))
                            .foregroundStyle(.white)
                            .frame(minWidth: 44, minHeight: 44)
                            .background(.black.opacity(0.45), in: Circle())
                            .contentShape(Circle())
                    }
                    .buttonStyle(.plain)
                    .disabled(selectedImage == nil)
                    .accessibilityLabel("Share image")

                    Menu {
                        if let image = selectedImage {
                            Button {
                                copyImage(image)
                            } label: {
                                Label("Copy Image", systemImage: "doc.on.doc")
                            }
                            Button {
                                AidenLinkOpener.presentShareSheet(items: [image])
                            } label: {
                                Label("Share…", systemImage: "square.and.arrow.up")
                            }
                            Divider()
                        }
                        Button {
                            save(selectedAttachments)
                        } label: {
                            Label("Save Image", systemImage: "square.and.arrow.down")
                        }
                        if attachments.count > 1 {
                            Button {
                                save(attachments)
                            } label: {
                                Label("Save All Images", systemImage: "square.stack.3d.down.right")
                            }
                        }
                    } label: {
                        Group {
                            if saver.isSaving {
                                ProgressView().tint(.white)
                            } else {
                                Image(systemName: "square.and.arrow.down")
                                    .font(.body.weight(.semibold))
                                    .foregroundStyle(.white)
                            }
                        }
                        .frame(minWidth: 44, minHeight: 44)
                        .background(.black.opacity(0.45), in: Circle())
                        .contentShape(Circle())
                    }
                    .disabled(saver.isSaving)
                    .accessibilityLabel("Image actions")
                }
            }
            .padding(.horizontal, 16)
            .padding(.top, 8)
            Spacer(minLength: 0)
        }
    }

    private func dismissDragGesture(screenHeight: CGFloat) -> some Gesture {
        DragGesture(minimumDistance: 12)
            .updating($activeDismissDrag) { value, state, _ in
                guard !isZoomed else {
                    state = nil
                    return
                }
                if state != nil {
                    state = value.translation
                } else if value.translation.height > 14,
                          abs(value.translation.height) > abs(value.translation.width) * 1.6 {
                    state = value.translation
                }
            }
            .onEnded { value in
                guard !isZoomed else {
                    snapBackDragOffset = .zero
                    return
                }
                let wasVerticalDismiss = value.translation.height > 14
                    && abs(value.translation.height) > abs(value.translation.width) * 1.6
                guard wasVerticalDismiss else {
                    snapBackDragOffset = .zero
                    return
                }
                let distance = max(0, value.translation.height)
                let velocity = value.velocity.height
                if AidenMediaDismissDrag.dismisses(distance: distance, velocity: velocity) {
                    closeViewer()
                } else {
                    snapBackDragOffset = value.translation
                    withAnimation(AidenMotion.settle(
                        from: distance,
                        to: 0,
                        velocity: velocity,
                        reduceMotion: reduceMotion
                    )) {
                        snapBackDragOffset = .zero
                    }
                }
            }
    }

    private func closeViewer() {
        guard reduceMotion else {
            dismiss()
            return
        }
        guard !isDismissingWithFade else { return }
        withAidenMotion(.fade, reduceMotion: true) {
            isDismissingWithFade = true
        }
        Task { @MainActor in
            try? await Task.sleep(for: .milliseconds(150))
            var transaction = Transaction(animation: nil)
            transaction.disablesAnimations = true
            withTransaction(transaction) { dismiss() }
        }
    }

    private func pruneDistantImages() {
        let keptIDs = Set(attachments.filter { isNearSelection($0) }.map(\.id))
        loadedImagesByID = loadedImagesByID.filter { keptIDs.contains($0.key) }
    }

    private var selectedImage: UIImage? {
        loadedImagesByID[selectedID]
    }

    private var selectedAttachments: [AidenMessageAttachment] {
        attachments.first { $0.id == selectedID }.map { [$0] } ?? []
    }

    private var positionLabel: String {
        guard attachments.count > 1,
              let index = attachments.firstIndex(where: { $0.id == selectedID })
        else { return attachments.first?.name ?? "Image" }
        return "\(index + 1) of \(attachments.count)"
    }

    private func isNearSelection(_ attachment: AidenMessageAttachment) -> Bool {
        guard let selectedIndex = attachments.firstIndex(where: { $0.id == selectedID }),
              let attachmentIndex = attachments.firstIndex(where: { $0.id == attachment.id })
        else { return false }
        return AidenAttachmentGalleryWindow.contains(
            index: attachmentIndex,
            selectedIndex: selectedIndex,
            count: attachments.count
        )
    }

    private func copyImage(_ image: UIImage) {
        UIPasteboard.general.image = image
        haptics.play(.selection, scope: hapticScope)
        AccessibilityNotification.Announcement("Copied Image").post()
        copyToastTask?.cancel()
        copyToastMessage = "Copied Image"
        copyToastTask = Task { @MainActor in
            try? await Task.sleep(for: .seconds(1.8))
            guard !Task.isCancelled else { return }
            copyToastMessage = nil
        }
    }

    private func shareSelectedImage() {
        guard let image = selectedImage else { return }
        AidenLinkOpener.presentShareSheet(items: [image])
    }

    private func save(_ requested: [AidenMessageAttachment]) {
        guard !requested.isEmpty else { return }
        saver.save {
            try await AidenPhotoLibrarySaving.save(
                attachments: Array(requested.prefix(20)),
                loadData: loadData
            )
        } onEnd: { ending, message, saveID in
            AccessibilityNotification.Announcement(message).post()
            if ending == .denied { showsPhotoSettingsRecovery = true }
            let haptic: AidenHapticEvent = switch ending {
            case .saved: .success
            case .denied: .warning
            case .failed: .error
            }
            haptics.play(haptic, scope: hapticScope, dedupeKey: "photo-save:\(saveID.uuidString)")
        }
    }
}

/// One save at a time from the gallery, and the message that says how it went.
struct AidenGallerySaveMachine: Equatable, Sendable {
    /// Also names the save to the haptic center, so it is never reused.
    typealias SaveID = UUID

    enum State: Equatable, Sendable {
        case idle
        case saving(SaveID)
        case showingMessage(SaveID, String)
    }

    enum Event: Equatable, Sendable {
        case saveAsked(SaveID)
        case ended(SaveID, message: String)
        /// There is nothing to say about a save that was called off.
        case cancelled(SaveID)
        case messageTimedOut(SaveID)
    }

    enum Effect: Equatable, Sendable {
        case startSave(SaveID)
    }

    private(set) var state: State = .idle

    private var current: SaveID? {
        switch state {
        case .idle: nil
        case .saving(let id), .showingMessage(let id, _): id
        }
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (event, state) {
        case (.saveAsked(let id), .idle), (.saveAsked(let id), .showingMessage):
            state = .saving(id)
            return [.startSave(id)]
        case (.saveAsked, .saving):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []

        case (.ended(let id, let message), .saving(let current)) where id == current:
            state = .showingMessage(id, message)
            return []

        case (.cancelled(let id), .saving(let current)) where id == current,
             (.messageTimedOut(let id), .showingMessage(let current, _)) where id == current:
            state = .idle
            return []

        case (.ended(let id, _), _), (.cancelled(let id), _), (.messageTimedOut(let id), _):
            if id == current { AidenMachineTrace.refused(event, in: state, by: Self.self) }
            return []
        }
    }
}

/// Saves the gallery's pictures, and says how it went.
@MainActor
@Observable
final class AidenGallerySaver {
    enum Ending: Equatable, Sendable {
        case saved
        case denied
        case failed
    }

    private(set) var isSaving = false
    private(set) var toastMessage: String?
    @ObservationIgnored private var machine = AidenGallerySaveMachine()
    @ObservationIgnored private var saving = AidenTaskSlot<AidenGallerySaveMachine.SaveID>()
    /// How long the message stays.
    @ObservationIgnored private let toastPause: @MainActor () async -> Void

    init(toastPause: @escaping @MainActor () async -> Void = { try? await Task.sleep(for: .seconds(2.5)) }) {
        self.toastPause = toastPause
    }

    /// Nil when it isn't started. `onEnd` isn't called for a save that was
    /// cancelled: there is nothing to say.
    @discardableResult
    func save(
        _ work: @escaping @MainActor () async throws -> Int,
        onEnd: @escaping @MainActor (Ending, _ message: String, _ saveID: UUID) -> Void
    ) -> Task<Void, Never>? {
        let asked = UUID()
        guard case .startSave(let id)? = send(.saveAsked(asked)).first else { return nil }
        return saving.start(id) { [self] in
            @MainActor func end(_ ending: Ending, _ message: String) {
                send(.ended(id, message: message))
                onEnd(ending, message, id)
            }
            do {
                let savedCount = try await work()
                end(.saved, savedCount == 1
                    ? String(localized: "Saved to Photos")
                    : String(localized: "Saved \(savedCount) images to Photos"))
            } catch AidenPhotoLibrarySavingError.denied {
                end(.denied, AidenPhotoLibrarySavingError.denied.localizedDescription)
            } catch let error where aidenIsCancellation(error) {
                send(.cancelled(id))
                saving.finish(id)
                return
            } catch {
                end(.failed, error.localizedDescription)
            }
            await toastPause()
            send(.messageTimedOut(id))
            saving.finish(id)
        }
    }

    @discardableResult
    private func send(_ event: AidenGallerySaveMachine.Event) -> [AidenGallerySaveMachine.Effect] {
        let effects = machine.handle(event)
        let isBusy: Bool
        let message: String?
        switch machine.state {
        case .idle: (isBusy, message) = (false, nil)
        case .saving: (isBusy, message) = (true, nil)
        case .showingMessage(_, let text): (isBusy, message) = (false, text)
        }
        if isSaving != isBusy { isSaving = isBusy }
        if toastMessage != message { toastMessage = message }
        return effects
    }
}

private struct AidenFullSizeAttachmentView: View {
    @Environment(\.aidenReduceMotion) private var reduceMotion
    let attachment: AidenMessageAttachment
    let loadData: (AidenMessageAttachment) async -> Data?
    let isActive: Bool
    var isSelected: Bool = true
    var onSingleTap: () -> Void = {}
    var onZoomChange: (Bool) -> Void = { _ in }
    var onImageLoaded: (UIImage) -> Void = { _ in }
    @State private var loader = AidenFullSizeImageLoader()
    @State private var hasDarkInk = false

    var body: some View {
        ZStack {
            Color.clear
            if let image = loader.image {
                AidenZoomableImageView(
                    image: image,
                    label: attachment.name,
                    isSelected: isSelected,
                    hasPaperBacking: hasDarkInk,
                    reduceMotion: reduceMotion,
                    onSingleTap: onSingleTap,
                    onZoomChange: onZoomChange
                )
                .ignoresSafeArea()
            } else if loader.failed {
                Button {
                    loader.retry()
                } label: {
                    Label("Retry Image", systemImage: "arrow.clockwise")
                        .foregroundStyle(.white)
                        .frame(minWidth: 44, minHeight: 44)
                        .padding()
                }
            } else {
                ProgressView().tint(.white)
                    .accessibilityLabel("Loading \(attachment.name)")
            }
        }
        .task(id: "\(loader.attempt)-\(isActive)") {
            await loader.load(isActive: isActive) {
                guard let data = await loadData(attachment), !Task.isCancelled else { return nil }
                return await AidenAttachmentImageDecoding.thumbnail(data: data, maximumPixelSize: 2_560)
            }
            if let image = loader.image {
                onImageLoaded(image)
                let darkInk = await Task.detached(priority: .utility) {
                    AidenAttachmentImageDecoding.hasDarkTransparentInk(image)
                }.value
                if !Task.isCancelled { hasDarkInk = darkInk }
            }
        }
    }
}

/// Native `UIScrollView` pinch-to-zoom (1x–4x) and double-tap (2x) image canvas
/// with tap-to-hide chrome and VoiceOver Zoom In / Zoom Out actions.
private struct AidenZoomableImageView: UIViewRepresentable {
    let image: UIImage
    let label: String
    let isSelected: Bool
    let hasPaperBacking: Bool
    let reduceMotion: Bool
    let onSingleTap: () -> Void
    let onZoomChange: (Bool) -> Void

    func makeUIView(context: Context) -> AidenZoomScrollView {
        AidenZoomScrollView()
    }

    func updateUIView(_ view: AidenZoomScrollView, context: Context) {
        view.onSingleTap = onSingleTap
        view.onZoomChange = onZoomChange
        view.reduceMotion = reduceMotion
        view.image = image
        view.hasPaperBacking = hasPaperBacking
        view.imageView.accessibilityLabel = label
        if !isSelected { view.resetZoom() }
    }
}

private final class AidenZoomScrollView: UIScrollView, UIScrollViewDelegate {
    static let doubleTapScale: CGFloat = 2.0
    static let maxScale: CGFloat = 4.0

    let imageView = UIImageView()
    var onSingleTap: () -> Void = {}
    var onZoomChange: (Bool) -> Void = { _ in }
    var reduceMotion = false

    var image: UIImage? {
        didSet {
            guard image !== oldValue else { return }
            imageView.image = image
            resetZoom()
            laidOutSize = .zero
            setNeedsLayout()
        }
    }

    var hasPaperBacking = false {
        didSet {
            guard hasPaperBacking != oldValue else { return }
            imageView.backgroundColor = hasPaperBacking ? UIColor(white: 0.96, alpha: 1) : nil
        }
    }

    private var laidOutSize = CGSize.zero
    private var isZoomedIn = false

    override init(frame: CGRect) {
        super.init(frame: frame)
        delegate = self
        showsHorizontalScrollIndicator = false
        showsVerticalScrollIndicator = false
        contentInsetAdjustmentBehavior = .never
        scrollsToTop = false
        minimumZoomScale = 1.0
        maximumZoomScale = Self.maxScale
        imageView.contentMode = .scaleAspectFit
        imageView.layer.minificationFilter = .trilinear
        imageView.isAccessibilityElement = true
        imageView.accessibilityTraits = .image
        addSubview(imageView)

        let doubleTap = UITapGestureRecognizer(target: self, action: #selector(handleDoubleTap(_:)))
        doubleTap.numberOfTapsRequired = 2
        addGestureRecognizer(doubleTap)

        let singleTap = UITapGestureRecognizer(target: self, action: #selector(handleSingleTap))
        singleTap.numberOfTapsRequired = 1
        singleTap.require(toFail: doubleTap)
        addGestureRecognizer(singleTap)

        updateAccessibility()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    private var isZoomed: Bool { zoomScale > minimumZoomScale + 0.01 }

    override func layoutSubviews() {
        super.layoutSubviews()
        if bounds.size != laidOutSize { fitImage() }
    }

    private func fitImage() {
        let size = bounds.size
        guard let imageSize = image?.size, imageSize.width > 0, imageSize.height > 0,
              size.width > 0, size.height > 0
        else { return }
        laidOutSize = size
        zoomScale = 1
        let scale = min(size.width / imageSize.width, size.height / imageSize.height)
        let fitted = CGSize(width: imageSize.width * scale, height: imageSize.height * scale)
        imageView.frame = CGRect(origin: .zero, size: fitted)
        contentSize = fitted
        minimumZoomScale = 1.0
        maximumZoomScale = Self.maxScale
        centerContent()
        contentOffset = CGPoint(x: -contentInset.left, y: -contentInset.top)
        reportZoom()
    }

    private func centerContent() {
        let horizontal = max((bounds.width - contentSize.width) / 2, 0)
        let vertical = max((bounds.height - contentSize.height) / 2, 0)
        let insets = UIEdgeInsets(top: vertical, left: horizontal, bottom: vertical, right: horizontal)
        if contentInset != insets { contentInset = insets }
    }

    func resetZoom() {
        guard zoomScale != minimumZoomScale else { return }
        setZoomScale(minimumZoomScale, animated: false)
    }

    @objc private func handleSingleTap() {
        onSingleTap()
    }

    @objc private func handleDoubleTap(_ tap: UITapGestureRecognizer) {
        if isZoomed {
            zoomOut()
        } else {
            zoomIn(at: tap.location(in: imageView))
        }
    }

    private func zoomIn(at point: CGPoint) {
        let scale = min(Self.doubleTapScale, maximumZoomScale)
        let size = CGSize(width: bounds.width / scale, height: bounds.height / scale)
        let content = imageView.bounds.size
        func origin(_ value: CGFloat, _ length: CGFloat, _ limit: CGFloat) -> CGFloat {
            length >= limit ? (limit - length) / 2 : min(max(value - length / 2, 0), limit - length)
        }
        let rect = CGRect(
            x: origin(point.x, size.width, content.width),
            y: origin(point.y, size.height, content.height),
            width: size.width,
            height: size.height
        )
        animateZoom { self.zoom(to: rect, animated: $0) }
    }

    private func zoomOut() {
        animateZoom { self.setZoomScale(self.minimumZoomScale, animated: $0) }
    }

    private func animateZoom(_ change: @escaping (_ animated: Bool) -> Void) {
        guard reduceMotion else {
            change(true)
            return
        }
        UIView.transition(
            with: self,
            duration: 0.15,
            options: [.transitionCrossDissolve, .curveEaseInOut, .allowUserInteraction]
        ) { change(false) }
    }

    private func reportZoom() {
        let zoomed = isZoomed
        guard zoomed != isZoomedIn else { return }
        isZoomedIn = zoomed
        updateAccessibility()
        onZoomChange(zoomed)
    }

    private func updateAccessibility() {
        imageView.accessibilityValue = isZoomedIn ? "Zoomed in" : nil
        imageView.accessibilityCustomActions = isZoomedIn
            ? [UIAccessibilityCustomAction(name: "Zoom Out") { [weak self] _ in
                self?.zoomOut()
                return true
            }]
            : [UIAccessibilityCustomAction(name: "Zoom In") { [weak self] _ in
                guard let self else { return false }
                let center = CGPoint(x: imageView.bounds.midX, y: imageView.bounds.midY)
                zoomIn(at: center)
                return true
            }]
    }

    override func gestureRecognizerShouldBegin(_ gesture: UIGestureRecognizer) -> Bool {
        if gesture === panGestureRecognizer {
            guard isZoomed else { return false }
            let translation = panGestureRecognizer.translation(in: self)
            if abs(translation.x) > abs(translation.y) {
                if translation.x > 0, contentOffset.x <= -contentInset.left + 0.5 { return false }
                if translation.x < 0, contentOffset.x >= contentSize.width - bounds.width + contentInset.right - 0.5 {
                    return false
                }
            }
        }
        return super.gestureRecognizerShouldBegin(gesture)
    }

    func viewForZooming(in scrollView: UIScrollView) -> UIView? { imageView }

    func scrollViewDidZoom(_ scrollView: UIScrollView) {
        centerContent()
        reportZoom()
    }
}

/// Reading one gallery page's picture at full size.
struct AidenFullSizeImageMachine: Equatable, Sendable {
    typealias LoadID = Int

    enum State: Equatable, Sendable {
        /// Off screen, or waiting for the view's task to run again.
        case unloaded
        case loading(LoadID)
        case loaded(UIImage)
        case failed
    }

    enum Event: Equatable, Sendable {
        /// The view's task began: on a page appearing, coming into or going
        /// out of reach, and a retry. It replaces the read before it.
        case taskBegan(isActive: Bool)
        case loaded(LoadID, UIImage)
        case failed(LoadID)
        case retryAsked
    }

    enum Effect: Equatable, Sendable {
        case startLoad(LoadID)
    }

    private(set) var state: State = .unloaded
    /// Changes on a retry, so the view's task runs again.
    private(set) var attempt = 0
    private var lastLoad: LoadID = 0

    mutating func handle(_ event: Event) -> [Effect] {
        switch (event, state) {
        case (.taskBegan(isActive: false), _):
            state = .unloaded
            return []
        case (.taskBegan(isActive: true), _):
            lastLoad += 1
            state = .loading(lastLoad)
            return [.startLoad(lastLoad)]

        case (.loaded(let id, let image), .loading(let current)) where id == current:
            state = .loaded(image)
            return []
        case (.failed(let id), .loading(let current)) where id == current:
            state = .failed
            return []
        case (.loaded, _), (.failed, _):
            return []

        case (.retryAsked, .failed):
            attempt += 1
            state = .unloaded
            return []
        case (.retryAsked, .unloaded), (.retryAsked, .loading), (.retryAsked, .loaded):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []
        }
    }
}

/// One gallery page's picture at full size. Only the page on screen and its
/// neighbours hold theirs.
@MainActor
@Observable
final class AidenFullSizeImageLoader {
    private(set) var image: UIImage?
    private(set) var failed = false
    private(set) var attempt = 0
    @ObservationIgnored private var machine = AidenFullSizeImageMachine()

    func retry() {
        send(.retryAsked)
    }

    /// Run by the view's task, which cancels it when the page leaves the
    /// screen or is asked again.
    func load(isActive: Bool, read: @MainActor () async -> UIImage?) async {
        guard case .startLoad(let id)? = send(.taskBegan(isActive: isActive)).first else { return }
        let picture = await read()
        guard !Task.isCancelled else { return }
        send(picture.map { .loaded(id, $0) } ?? .failed(id))
    }

    @discardableResult
    private func send(_ event: AidenFullSizeImageMachine.Event) -> [AidenFullSizeImageMachine.Effect] {
        let effects = machine.handle(event)
        let picture: UIImage? = if case .loaded(let loaded) = machine.state { loaded } else { nil }
        if image !== picture { image = picture }
        let hasFailed = machine.state == .failed
        if failed != hasFailed { failed = hasFailed }
        if attempt != machine.attempt { attempt = machine.attempt }
        return effects
    }
}

enum AidenAttachmentImageDecoding {
    static func validatedData(
        _ data: Data,
        mimeType: String,
        declaredSize: Int
    ) async -> Data? {
        await AidenAttachmentImageDecoder.shared.validatedData(
            data,
            mimeType: mimeType,
            declaredSize: declaredSize
        )
    }

    static func thumbnail(data: Data, maximumPixelSize: Int) async -> UIImage? {
        await AidenAttachmentImageDecoder.shared.thumbnail(
            data: data,
            maximumPixelSize: maximumPixelSize
        )
    }

    /// True when a transparent image's visible pixels are predominantly dark ink
    /// (luminance < 0.35 with >= 5% transparent area) so dark mode can give it a
    /// light backing.
    nonisolated static func hasDarkTransparentInk(_ image: UIImage) -> Bool {
        guard let cg = image.cgImage else { return false }
        switch cg.alphaInfo {
        case .none, .noneSkipFirst, .noneSkipLast: return false
        default: break
        }
        let side = 32
        var pixels = [UInt8](repeating: 0, count: side * side * 4)
        let drawn = pixels.withUnsafeMutableBytes { buffer -> Bool in
            guard let space = CGColorSpace(name: CGColorSpace.sRGB),
                  let context = CGContext(
                      data: buffer.baseAddress,
                      width: side,
                      height: side,
                      bitsPerComponent: 8,
                      bytesPerRow: side * 4,
                      space: space,
                      bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
                  )
            else { return false }
            context.interpolationQuality = .medium
            context.draw(cg, in: CGRect(x: 0, y: 0, width: side, height: side))
            return true
        }
        guard drawn else { return false }
        var transparent = 0
        var visibleAlpha = 0.0
        var visibleLight = 0.0
        for index in stride(from: 0, to: pixels.count, by: 4) {
            let alpha = pixels[index + 3]
            if alpha < 200 { transparent += 1 }
            guard alpha >= 64 else { continue }
            visibleAlpha += Double(alpha)
            visibleLight += 0.2126 * Double(pixels[index])
                + 0.7152 * Double(pixels[index + 1])
                + 0.0722 * Double(pixels[index + 2])
        }
        guard visibleAlpha > 0, Double(transparent) >= Double(side * side) * 0.05 else { return false }
        return visibleLight / visibleAlpha < 0.35
    }
}

enum AidenAttachmentThumbnailCacheKey {
    static func make(data: Data, maximumPixelSize: Int) -> String {
        let digest = Data(SHA256.hash(data: data)).base64EncodedString()
        return "\(maximumPixelSize):\(digest)"
    }
}

private actor AidenAttachmentImageDecoder {
    static let shared = AidenAttachmentImageDecoder()
    private let thumbnailCache: NSCache<NSString, UIImage>

    init() {
        thumbnailCache = NSCache<NSString, UIImage>()
        thumbnailCache.countLimit = 24
        thumbnailCache.totalCostLimit = 32 * 1_024 * 1_024
    }

    func validatedData(_ data: Data, mimeType: String, declaredSize: Int) -> Data? {
        guard !Task.isCancelled else { return nil }
        return AidenAttachmentImageValidation.validatedData(
            data,
            mimeType: mimeType,
            declaredSize: declaredSize
        )
    }

    func thumbnail(data: Data, maximumPixelSize: Int) -> UIImage? {
        guard !Task.isCancelled else { return nil }
        guard maximumPixelSize > 0 else { return nil }
        let cacheKey = AidenAttachmentThumbnailCacheKey.make(
            data: data,
            maximumPixelSize: maximumPixelSize
        ) as NSString
        if let cached = thumbnailCache.object(forKey: cacheKey) {
            return cached
        }
        guard !Task.isCancelled,
              let source = CGImageSourceCreateWithData(data as CFData, nil),
              let image = CGImageSourceCreateThumbnailAtIndex(source, 0, [
                  kCGImageSourceCreateThumbnailFromImageAlways: true,
                  kCGImageSourceCreateThumbnailWithTransform: true,
                  kCGImageSourceThumbnailMaxPixelSize: maximumPixelSize,
                  kCGImageSourceShouldCacheImmediately: true,
              ] as CFDictionary)
        else { return nil }
        guard !Task.isCancelled else { return nil }
        let decoded = UIImage(cgImage: image)
        thumbnailCache.setObject(
            decoded,
            forKey: cacheKey,
            cost: image.bytesPerRow * image.height
        )
        return decoded
    }
}

enum AidenPhotoLibrarySavingError: LocalizedError {
    case denied
    case invalidImage

    var errorDescription: String? {
        switch self {
        case .denied: String(localized: "Allow Aiden On The Go to add images in Photos Settings, then try again.")
        case .invalidImage: String(localized: "One or more images could not be saved.")
        }
    }
}

enum AidenPhotoLibrarySaving {
    @MainActor
    static func save(
        attachments: [AidenMessageAttachment],
        loadData: (AidenMessageAttachment) async -> Data?
    ) async throws -> Int {
        guard !attachments.isEmpty, attachments.count <= 20 else {
            throw AidenPhotoLibrarySavingError.invalidImage
        }
        let status = await PHPhotoLibrary.requestAuthorization(for: .addOnly)
        guard status == .authorized || status == .limited else {
            throw AidenPhotoLibrarySavingError.denied
        }

        let fileManager = FileManager.default
        let directory = fileManager.temporaryDirectory
            .appending(path: "AidenPhotoSave-\(UUID().uuidString)", directoryHint: .isDirectory)
        try fileManager.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? fileManager.removeItem(at: directory) }
        var urls: [URL] = []
        urls.reserveCapacity(attachments.count)
        for (index, attachment) in attachments.enumerated() {
            try Task.checkCancellation()
            guard let data = await loadData(attachment) else {
                throw AidenPhotoLibrarySavingError.invalidImage
            }
            let url = try await stage(
                data: data,
                attachment: attachment,
                index: index,
                directory: directory
            )
            urls.append(url)
        }
        try await PHPhotoLibrary.shared().performChanges {
            for url in urls {
                PHAssetCreationRequest.forAsset().addResource(
                    with: .photo,
                    fileURL: url,
                    options: nil
                )
            }
        }
        return urls.count
    }

    private static func stage(
        data: Data,
        attachment: AidenMessageAttachment,
        index: Int,
        directory: URL
    ) async throws -> URL {
        let worker = Task.detached(priority: .utility) {
            try Task.checkCancellation()
            guard AidenAttachmentImageValidation.validatedData(
                data,
                mimeType: attachment.mimeType,
                declaredSize: attachment.size
            ) != nil else { throw AidenPhotoLibrarySavingError.invalidImage }
            let ext = attachment.mimeType == "image/png" ? "png" : "jpg"
            let url = directory.appending(path: "\(index)-\(UUID().uuidString).\(ext)")
            try data.write(to: url, options: [.atomic, .completeFileProtection])
            try Task.checkCancellation()
            return url
        }
        return try await withTaskCancellationHandler {
            try await worker.value
        } onCancel: {
            worker.cancel()
        }
    }
}
