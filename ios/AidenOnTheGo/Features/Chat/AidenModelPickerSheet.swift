import SwiftUI
import UIKit

/// Pure stepping helper for VoiceOver `.accessibilityAdjustableAction` on the
/// composer model chip and inline effort pickers.
enum AidenThinkingLevelStepper {
    static func steppedLevel(current: String?, in levels: [String], delta: Int) -> String? {
        guard levels.count > 1, delta != 0 else { return nil }
        let targetIndex: Int
        if let current, let currentIndex = levels.firstIndex(of: current) {
            targetIndex = min(max(currentIndex + delta, 0), levels.count - 1)
            guard targetIndex != currentIndex else { return nil }
        } else {
            targetIndex = delta > 0 ? 0 : levels.count - 1
        }
        return levels[targetIndex]
    }
}

/// Stable composite identifier for a model within a provider (collision-free
/// even if IDs contain delimiters like `::`).
struct AidenModelKey: Hashable, Sendable {
    let providerId: String
    let modelId: String
}

/// Pure policy deciding when a downward sheet drag from `.large` to `.medium`
/// was a fast flick meant to dismiss the model picker cleanly instead of
/// snagging on `.medium`. VoiceOver detent changes and mid-list scroll drags
/// never auto-close.
enum AidenModelPickerDetentPolicy {
    static let flickCloseVelocityThreshold: CGFloat = 800

    static func shouldCloseOnDetentTransition(
        from old: PresentationDetent,
        to new: PresentationDetent,
        downwardVelocity: CGFloat,
        startedAtScrollTop: Bool = true,
        isVoiceOverRunning: Bool
    ) -> Bool {
        guard old == .large, new == .medium, startedAtScrollTop, !isVoiceOverRunning else { return false }
        return downwardVelocity >= flickCloseVelocityThreshold
    }
}

/// Medium and large detents for the model picker sheet: dragging down from
/// `.large` rests at `.medium` on a slow drag and closes immediately on a fast
/// flick (`AidenModelPickerDetentPolicy`).
struct AidenModelPickerDetents: ViewModifier {
    let onClose: () -> Void
    @State private var detent: PresentationDetent = .medium
    @State private var drag = AidenSheetDragProbe.Tracker()

    func body(content: Content) -> some View {
        content
            .background(AidenSheetDragProbe(tracker: drag))
            .presentationDetents([.medium, .large], selection: $detent)
            .presentationDragIndicator(.visible)
            .onChange(of: detent) { old, new in
                if AidenModelPickerDetentPolicy.shouldCloseOnDetentTransition(
                    from: old,
                    to: new,
                    downwardVelocity: drag.downwardVelocity,
                    startedAtScrollTop: drag.startedAtScrollTop,
                    isVoiceOverRunning: UIAccessibility.isVoiceOverRunning
                ) {
                    drag.reset()
                    onClose()
                }
            }
    }
}

/// Passively observes pan velocity on the enclosing sheet presentation without
/// interfering with UIKit's sheet drag or scroll gestures. Gates flick-to-close
/// on drags that begin on the sheet chrome or at the top edge of an enclosing
/// scroll view so fast scrolling inside a long model list never closes the sheet.
private struct AidenSheetDragProbe: UIViewRepresentable {
    @MainActor
    final class Tracker {
        var downwardVelocity: CGFloat = 0
        var startedAtScrollTop: Bool = true

        func reset() {
            downwardVelocity = 0
            startedAtScrollTop = true
        }
    }

    let tracker: Tracker

    func makeUIView(context: Context) -> ProbeView { ProbeView(tracker: tracker) }
    func updateUIView(_ view: ProbeView, context: Context) {
        view.attachIfNeeded()
    }
    static func dismantleUIView(_ view: ProbeView, coordinator: ()) { view.detach() }

    final class ProbeView: UIView, UIGestureRecognizerDelegate {
        private let tracker: Tracker
        private var pan: UIPanGestureRecognizer?
        private weak var activeScrollView: UIScrollView?

        init(tracker: Tracker) {
            self.tracker = tracker
            super.init(frame: .zero)
            isUserInteractionEnabled = false
            isAccessibilityElement = false
            accessibilityElementsHidden = true
        }

        @available(*, unavailable)
        required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

        override func didMoveToWindow() {
            super.didMoveToWindow()
            guard window != nil else {
                detach()
                return
            }
            attachIfNeeded()
            if pan == nil {
                DispatchQueue.main.async { [weak self] in
                    self?.attachIfNeeded()
                }
            }
        }

        override func layoutSubviews() {
            super.layoutSubviews()
            if pan == nil {
                attachIfNeeded()
            }
        }

        func attachIfNeeded() {
            guard window != nil, pan == nil, let sheet = sheetView else { return }
            let recognizer = UIPanGestureRecognizer(target: self, action: #selector(panned(_:)))
            recognizer.cancelsTouchesInView = false
            recognizer.delaysTouchesEnded = false
            recognizer.delegate = self
            sheet.addGestureRecognizer(recognizer)
            pan = recognizer
        }

        func detach() {
            if let pan {
                pan.delegate = nil
                pan.view?.removeGestureRecognizer(pan)
            }
            pan = nil
            activeScrollView = nil
            tracker.reset()
        }

        private var sheetView: UIView? {
            var responder: UIResponder? = self
            while let next = responder?.next {
                if let controller = next as? UIViewController,
                   controller.presentingViewController != nil,
                   let sheet = controller.presentationController as? UISheetPresentationController {
                    return sheet.presentedView ?? controller.view
                }
                responder = next
            }
            return nil
        }

        private func scrollView(at point: CGPoint, in sheet: UIView) -> UIScrollView? {
            var current = sheet.hitTest(point, with: nil)
            while let view = current, view !== sheet {
                if let scrollView = view as? UIScrollView, scrollView.isScrollEnabled {
                    return scrollView
                }
                current = view.superview
            }
            return nil
        }

        @objc private func panned(_ pan: UIPanGestureRecognizer) {
            switch pan.state {
            case .began:
                tracker.downwardVelocity = 0
                if let sheet = pan.view,
                   let scrollView = scrollView(at: pan.location(in: sheet), in: sheet) {
                    activeScrollView = scrollView
                    tracker.startedAtScrollTop = scrollView.contentOffset.y <= -scrollView.adjustedContentInset.top + 1.0
                } else {
                    activeScrollView = nil
                    tracker.startedAtScrollTop = true
                }
            case .changed, .ended:
                if let scrollView = activeScrollView,
                   scrollView.contentOffset.y > -scrollView.adjustedContentInset.top + 1.5 {
                    tracker.startedAtScrollTop = false
                    tracker.downwardVelocity = 0
                    return
                }
                tracker.downwardVelocity = tracker.startedAtScrollTop ? max(pan.velocity(in: nil).y, 0) : 0
                if pan.state == .ended {
                    activeScrollView = nil
                }
            default:
                activeScrollView = nil
                tracker.reset()
            }
        }

        func gestureRecognizer(
            _ gestureRecognizer: UIGestureRecognizer,
            shouldRecognizeSimultaneouslyWith otherGestureRecognizer: UIGestureRecognizer
        ) -> Bool {
            true
        }
    }
}

/// Device-local Favorites + MRU history of recently selected models per paired
/// Mac (zero network), seeded from `AidenModelPreferenceStore` and validated
/// against the host's current model inventory before display.
final class AidenModelPickerRecentsStore: @unchecked Sendable {
    static let shared = AidenModelPickerRecentsStore()

    private struct Entry: Codable, Equatable {
        let providerId: String
        let modelId: String
        let thinkingLevel: String?
    }

    private struct FavoriteEntry: Codable, Equatable {
        let providerId: String
        let modelId: String
    }

    private struct Snapshot: Codable {
        var version = 1
        var byInstance: [String: [Entry]] = [:]
        var favoritesByInstance: [String: [FavoriteEntry]]? = nil
    }

    private static let snapshotKey = "aiden.model-picker-recents.v1"
    private static let maximumPerInstance = 5
    private static let maximumFavoritesPerInstance = 24
    private static let maximumIDLength = 256
    private static let maximumSnapshotBytes = 65_536

    private let defaults: UserDefaults
    private let lock = NSLock()
    private var snapshot: Snapshot

    init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
        if let data = defaults.data(forKey: Self.snapshotKey),
           data.count <= Self.maximumSnapshotBytes,
           let decoded = try? JSONDecoder().decode(Snapshot.self, from: data),
           decoded.version == 1 {
            snapshot = Snapshot(
                byInstance: decoded.byInstance
                    .filter { Self.isSafeID($0.key) }
                    .mapValues { entries in
                        var seen = Set<AidenModelKey>()
                        return Array(
                            entries
                                .filter { Self.isSafe($0) && seen.insert(AidenModelKey(providerId: $0.providerId, modelId: $0.modelId)).inserted }
                                .prefix(Self.maximumPerInstance)
                        )
                    }
                    .filter { !$0.value.isEmpty },
                favoritesByInstance: decoded.favoritesByInstance?
                    .filter { Self.isSafeID($0.key) }
                    .mapValues { entries in
                        var seen = Set<AidenModelKey>()
                        return Array(
                            entries
                                .filter { Self.isSafeFavorite($0) && seen.insert(AidenModelKey(providerId: $0.providerId, modelId: $0.modelId)).inserted }
                                .prefix(Self.maximumFavoritesPerInstance)
                        )
                    }
                    .filter { !$0.value.isEmpty }
            )
        } else {
            snapshot = Snapshot()
        }
    }

    func favoriteKeys(for instanceID: String?) -> Set<AidenModelKey> {
        guard let instanceID, Self.isSafeID(instanceID) else { return [] }
        lock.lock()
        let entries = snapshot.favoritesByInstance?[instanceID] ?? []
        lock.unlock()
        return Set(entries.map { AidenModelKey(providerId: $0.providerId, modelId: $0.modelId) })
    }

    func isFavorite(providerId: String, modelId: String, for instanceID: String?) -> Bool {
        favoriteKeys(for: instanceID).contains(AidenModelKey(providerId: providerId, modelId: modelId))
    }

    @discardableResult
    func toggleFavorite(providerId: String, modelId: String, for instanceID: String?) -> Bool {
        guard let instanceID, Self.isSafeID(instanceID),
              Self.isSafeID(providerId), Self.isSafeID(modelId)
        else { return false }
        let entry = FavoriteEntry(providerId: providerId, modelId: modelId)
        lock.lock()
        defer { lock.unlock() }
        var existing = snapshot.favoritesByInstance?[instanceID] ?? []
        let wasFavorite = existing.contains(entry)
        let isNowFavorite: Bool
        if wasFavorite {
            existing.removeAll { $0 == entry }
            isNowFavorite = false
        } else {
            existing = Array(([entry] + existing).prefix(Self.maximumFavoritesPerInstance))
            isNowFavorite = true
        }
        var next = snapshot
        var map = next.favoritesByInstance ?? [:]
        map[instanceID] = existing.isEmpty ? nil : existing
        next.favoritesByInstance = map.isEmpty ? nil : map
        return persistLocked(next) ? isNowFavorite : wasFavorite
    }

    func favoriteItems(
        providers: [AidenProvider],
        for instanceID: String?,
        chatID: String? = nil,
        query: String,
        preferenceStore: AidenModelPreferenceStore = .shared
    ) -> [AidenModelPickerRecentItem] {
        guard query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
              let instanceID, Self.isSafeID(instanceID)
        else { return [] }
        lock.lock()
        let entries = snapshot.favoritesByInstance?[instanceID] ?? []
        lock.unlock()
        guard !entries.isEmpty else { return [] }
        let levelsByKey = rememberedLevelsByKey(for: instanceID, chatID: chatID, preferenceStore: preferenceStore)
        var seen = Set<AidenModelKey>()
        return entries.compactMap { entry in
            let modelKey = AidenModelKey(providerId: entry.providerId, modelId: entry.modelId)
            guard let provider = providers.first(where: { $0.id == entry.providerId }),
                  let model = provider.models.first(where: { $0.id == entry.modelId }),
                  seen.insert(modelKey).inserted
            else { return nil }
            let level = AidenModelPickerSection.resolvedThinkingLevel(
                for: model,
                isSelected: false,
                selectedLevel: nil,
                rememberedLevel: levelsByKey[modelKey]
            )
            return AidenModelPickerRecentItem(provider: provider, model: model, thinkingLevel: level)
        }
    }

    func recents(
        for instanceID: String?,
        chatID: String? = nil,
        preferenceStore: AidenModelPreferenceStore = .shared
    ) -> [AidenChatModelSelection] {
        guard let instanceID, Self.isSafeID(instanceID) else { return [] }
        lock.lock()
        let stored = snapshot.byInstance[instanceID] ?? []
        lock.unlock()

        var combined: [AidenChatModelSelection] = []
        var seen = Set<AidenModelKey>()

        func appendUnique(_ selection: AidenChatModelSelection?) {
            guard let selection,
                  let providerId = selection.providerId,
                  let modelId = selection.modelId,
                  Self.isSafeID(providerId),
                  Self.isSafeID(modelId)
            else { return }
            let key = AidenModelKey(providerId: providerId, modelId: modelId)
            guard seen.insert(key).inserted else { return }
            combined.append(selection)
        }

        for entry in stored {
            appendUnique(AidenChatModelSelection(
                providerId: entry.providerId,
                modelId: entry.modelId,
                thinkingLevel: entry.thinkingLevel
            ))
        }
        if let chatID {
            appendUnique(preferenceStore.chatSelection(for: instanceID, chatID: chatID))
        }
        appendUnique(preferenceStore.selection(for: instanceID))
        return Array(combined.prefix(Self.maximumPerInstance))
    }

    /// Builds a single O(1) lookup map of remembered thinking levels across
    /// stored recents AND `preferenceStore` chat/instance fallbacks (without
    /// truncating the fallbacks behind `.prefix(5)`).
    func rememberedLevelsByKey(
        for instanceID: String?,
        chatID: String? = nil,
        preferenceStore: AidenModelPreferenceStore = .shared
    ) -> [AidenModelKey: String] {
        guard let instanceID, Self.isSafeID(instanceID) else { return [:] }
        lock.lock()
        let stored = snapshot.byInstance[instanceID] ?? []
        lock.unlock()

        var map: [AidenModelKey: String] = [:]
        func insertIfAbsent(_ providerId: String?, _ modelId: String?, _ level: String?) {
            guard let providerId, let modelId, let level,
                  Self.isSafeID(providerId), Self.isSafeID(modelId), Self.isSafeID(level)
            else { return }
            let key = AidenModelKey(providerId: providerId, modelId: modelId)
            if map[key] == nil {
                map[key] = level
            }
        }

        for entry in stored {
            insertIfAbsent(entry.providerId, entry.modelId, entry.thinkingLevel)
        }
        if let chatID, let chatSelection = preferenceStore.chatSelection(for: instanceID, chatID: chatID) {
            insertIfAbsent(chatSelection.providerId, chatSelection.modelId, chatSelection.thinkingLevel)
        }
        if let defaultSelection = preferenceStore.selection(for: instanceID) {
            insertIfAbsent(defaultSelection.providerId, defaultSelection.modelId, defaultSelection.thinkingLevel)
        }
        return map
    }

    func record(_ selection: AidenChatModelSelection, for instanceID: String?) {
        guard let instanceID, Self.isSafeID(instanceID),
              let providerId = selection.providerId, Self.isSafeID(providerId),
              let modelId = selection.modelId, Self.isSafeID(modelId)
        else { return }
        let safeLevel = selection.thinkingLevel.flatMap { Self.isSafeID($0) ? $0 : nil }
        let entry = Entry(providerId: providerId, modelId: modelId, thinkingLevel: safeLevel)

        lock.lock()
        defer { lock.unlock() }
        let existing = snapshot.byInstance[instanceID] ?? []
        let updated = Array(
            ([entry] + existing.filter { !($0.providerId == providerId && $0.modelId == modelId) })
                .prefix(Self.maximumPerInstance)
        )
        guard updated != existing else { return }
        var next = snapshot
        next.byInstance[instanceID] = updated
        _ = persistLocked(next)
    }

    func rememberedLevel(
        for instanceID: String?,
        providerId: String,
        modelId: String,
        chatID: String? = nil,
        preferenceStore: AidenModelPreferenceStore = .shared
    ) -> String? {
        rememberedLevelsByKey(for: instanceID, chatID: chatID, preferenceStore: preferenceStore)[
            AidenModelKey(providerId: providerId, modelId: modelId)
        ]
    }

    @discardableResult
    private func persistLocked(_ next: Snapshot) -> Bool {
        guard let data = try? JSONEncoder().encode(next),
              data.count <= Self.maximumSnapshotBytes else { return false }
        snapshot = next
        defaults.set(data, forKey: Self.snapshotKey)
        return true
    }

    private static func isSafe(_ entry: Entry) -> Bool {
        isSafeID(entry.providerId) && isSafeID(entry.modelId) && (entry.thinkingLevel.map(isSafeID) ?? true)
    }

    private static func isSafeFavorite(_ entry: FavoriteEntry) -> Bool {
        isSafeID(entry.providerId) && isSafeID(entry.modelId)
    }

    private static func isSafeID(_ value: String) -> Bool {
        !value.isEmpty && value.count <= maximumIDLength
            && !value.unicodeScalars.contains { CharacterSet.controlCharacters.contains($0) }
    }
}

/// One validated entry in the model picker's local Favorites or Recents section.
struct AidenModelPickerRecentItem: Identifiable, Equatable {
    let provider: AidenProvider
    let model: AidenModel
    let thinkingLevel: String?

    var id: AidenModelKey { AidenModelKey(providerId: provider.id, modelId: model.id) }
}

/// One provider and the models of its that match the search.
struct AidenModelPickerSection: Identifiable, Equatable {
    let provider: AidenProvider
    let models: [AidenModel]
    var id: String { provider.id }

    /// The Mac's visible models by provider, narrowed to those whose own name
    /// or provider's name contains `query`.
    static func sections(_ providers: [AidenProvider], query: String) -> [Self] {
        let needle = query.trimmingCharacters(in: .whitespacesAndNewlines)
        return providers.compactMap { provider in
            let models = needle.isEmpty || provider.label.localizedCaseInsensitiveContains(needle)
                ? provider.models
                : provider.models.filter { $0.label.localizedCaseInsensitiveContains(needle) }
            return models.isEmpty ? nil : Self(provider: provider, models: models)
        }
    }

    /// Validates locally remembered recent selections against the current
    /// visible provider catalog, excluding models already surfaced in Favorites.
    /// Hidden while a search query is active so search results stay deduplicated.
    static func recentItems(
        providers: [AidenProvider],
        recents: [AidenChatModelSelection],
        excludingFavorites favoriteKeys: Set<AidenModelKey> = [],
        query: String
    ) -> [AidenModelPickerRecentItem] {
        guard query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return [] }
        var seen = favoriteKeys
        return recents.compactMap { selection in
            guard let providerId = selection.providerId,
                  let modelId = selection.modelId,
                  let provider = providers.first(where: { $0.id == providerId }),
                  let model = provider.models.first(where: { $0.id == modelId }),
                  seen.insert(AidenModelKey(providerId: providerId, modelId: modelId)).inserted
            else {
                return nil
            }
            let validatedLevel: String?
            if let levels = model.thinkingLevels, !levels.isEmpty {
                if let remembered = selection.thinkingLevel, levels.contains(remembered) {
                    validatedLevel = remembered
                } else {
                    validatedLevel = model.effectiveThinkingLevel
                }
            } else {
                validatedLevel = nil
            }
            return AidenModelPickerRecentItem(
                provider: provider,
                model: model,
                thinkingLevel: validatedLevel
            )
        }
    }

    /// Resolves the thinking level to apply on a 1-tap row selection: preserves
    /// the current level if already selected, otherwise uses a valid remembered
    /// level, falling back to `model.effectiveThinkingLevel`.
    static func resolvedThinkingLevel(
        for model: AidenModel,
        isSelected: Bool,
        selectedLevel: String?,
        rememberedLevel: String?
    ) -> String? {
        guard let levels = model.thinkingLevels, !levels.isEmpty else { return nil }
        if isSelected, let selectedLevel, levels.contains(selectedLevel) {
            return selectedLevel
        }
        if let rememberedLevel, levels.contains(rememberedLevel) {
            return rememberedLevel
        }
        return model.effectiveThinkingLevel
    }
}

/// The chat's model picker. The composer's model chip and the Agent Slider's
/// Other models open it.
struct AidenModelPickerSheet: View {
    let model: AidenChatViewModel

    var body: some View {
        AidenModelPickerList(
            providers: model.visibleProviders,
            selectedProviderId: model.selectedProviderId,
            selectedModelId: model.selectedModelId,
            selectedLevel: model.selectedThinkingLevel,
            instanceId: model.owner.instanceId,
            chatId: model.chat.id
        ) { providerId, modelId, level in
            model.selectModel(providerId: providerId, modelId: modelId, thinkingLevel: level)
        }
    }
}

/// The models on a stack of their own, for the composer's model chip.
struct AidenModelPickerList: View {
    @Environment(\.dismiss) private var dismiss
    let providers: [AidenProvider]
    let selectedProviderId: String?
    let selectedModelId: String?
    let selectedLevel: String?
    var instanceId: String? = nil
    var chatId: String? = nil
    var recentsStore: AidenModelPickerRecentsStore = .shared
    var preferenceStore: AidenModelPreferenceStore = .shared
    /// Provider, model and level; no level for a model without them.
    let onSelect: (String, String, String?) -> Void
    @State private var path: [AidenModelPickerPage] = []

    var body: some View {
        NavigationStack(path: $path) {
            page(.models)
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) {
                        Button {
                            dismiss()
                        } label: {
                            Label("Close", systemImage: "xmark")
                        }
                        .accessibilityIdentifier("aiden.modelPicker.close")
                    }
                }
                .navigationDestination(for: AidenModelPickerPage.self) { page($0) }
        }
        .modifier(AidenModelPickerDetents { dismiss() })
    }

    private func page(_ page: AidenModelPickerPage) -> some View {
        AidenModelPickerPageView(
            page: page,
            title: "Models",
            providers: providers,
            selectedProviderId: selectedProviderId,
            selectedModelId: selectedModelId,
            selectedLevel: selectedLevel,
            instanceId: instanceId,
            chatId: chatId,
            recentsStore: recentsStore,
            preferenceStore: preferenceStore,
            onOpen: { path.append($0) },
            onSelect: {
                onSelect($0, $1, $2)
                dismiss()
            }
        )
    }
}

enum AidenModelPickerPage: Hashable {
    case models
    case levels(providerId: String, modelId: String)
}

/// A page of the model picker, for whichever stack it is on: the models, or
/// one model's levels.
struct AidenModelPickerPageView: View {
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?
    let page: AidenModelPickerPage
    /// The title of the page of models.
    let title: LocalizedStringKey
    let providers: [AidenProvider]
    let selectedProviderId: String?
    let selectedModelId: String?
    let selectedLevel: String?
    var instanceId: String? = nil
    var chatId: String? = nil
    var recentsStore: AidenModelPickerRecentsStore = .shared
    var preferenceStore: AidenModelPreferenceStore = .shared
    let onOpen: (AidenModelPickerPage) -> Void
    /// Provider, model and level; no level for a model without them.
    let onSelect: (String, String, String?) -> Void

    var body: some View {
        switch page {
        case .models:
            AidenModelPickerModels(
                title: title,
                providers: providers,
                selectedProviderId: selectedProviderId,
                selectedModelId: selectedModelId,
                selectedLevel: selectedLevel,
                instanceId: instanceId,
                chatId: chatId,
                recentsStore: recentsStore,
                preferenceStore: preferenceStore
            ) { providerId, modelId, level in
                select(providerId, modelId, level)
            }
        case .levels(let providerId, let modelId):
            if let model = providers.first(where: { $0.id == providerId })?.models.first(where: { $0.id == modelId }) {
                AidenModelPickerLevels(
                    model: model,
                    selectedLevel: selectedProviderId == providerId && selectedModelId == modelId ? selectedLevel : nil
                ) { level in
                    select(providerId, modelId, level)
                }
            } else {
                // The Mac dropped the model while its levels were open.
                AidenPlainNotice("Model unavailable", message: String(localized: "Your computer no longer offers it."))
                    .frame(maxHeight: .infinity)
                    .modifier(AidenModelPickerBackground())
            }
        }
    }

    private func select(_ providerId: String, _ modelId: String, _ level: String?) {
        haptics?.play(.selection)
        recentsStore.record(
            AidenChatModelSelection(providerId: providerId, modelId: modelId, thinkingLevel: level),
            for: instanceId
        )
        onSelect(providerId, modelId, level)
    }
}

/// Every model the Mac offers, by provider, with local Favorites & Recents at
/// the top and 1-tap selection + inline effort `Menu` on adjustable rows. It's
/// a list because a top-level `Menu` builds every model before it opens, which
/// froze the app on a long catalog; a list builds only the rows on screen.
private struct AidenModelPickerModels: View {
    @Environment(\.aidenPalette) private var palette
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?
    let title: LocalizedStringKey
    let providers: [AidenProvider]
    let selectedProviderId: String?
    let selectedModelId: String?
    let selectedLevel: String?
    let instanceId: String?
    let chatId: String?
    let recentsStore: AidenModelPickerRecentsStore
    let preferenceStore: AidenModelPreferenceStore
    let onSelect: (String, String, String?) -> Void
    @State private var query = ""
    /// Worked out when the catalog, favorites, or search changes, not on every draw.
    @State private var sections: [AidenModelPickerSection]
    @State private var favorites: [AidenModelPickerRecentItem]
    @State private var recents: [AidenModelPickerRecentItem]
    @State private var favoriteKeys: Set<AidenModelKey>
    @State private var rememberedLevelsByKey: [AidenModelKey: String]

    init(
        title: LocalizedStringKey,
        providers: [AidenProvider],
        selectedProviderId: String?,
        selectedModelId: String?,
        selectedLevel: String?,
        instanceId: String?,
        chatId: String?,
        recentsStore: AidenModelPickerRecentsStore,
        preferenceStore: AidenModelPreferenceStore,
        onSelect: @escaping (String, String, String?) -> Void
    ) {
        self.title = title
        self.providers = providers
        self.selectedProviderId = selectedProviderId
        self.selectedModelId = selectedModelId
        self.selectedLevel = selectedLevel
        self.instanceId = instanceId
        self.chatId = chatId
        self.recentsStore = recentsStore
        self.preferenceStore = preferenceStore
        self.onSelect = onSelect
        let initialFavKeys = recentsStore.favoriteKeys(for: instanceId)
        _favoriteKeys = State(initialValue: initialFavKeys)
        _rememberedLevelsByKey = State(initialValue: recentsStore.rememberedLevelsByKey(
            for: instanceId,
            chatID: chatId,
            preferenceStore: preferenceStore
        ))
        _sections = State(initialValue: AidenModelPickerSection.sections(providers, query: ""))
        _favorites = State(initialValue: recentsStore.favoriteItems(
            providers: providers,
            for: instanceId,
            chatID: chatId,
            query: "",
            preferenceStore: preferenceStore
        ))
        _recents = State(initialValue: AidenModelPickerSection.recentItems(
            providers: providers,
            recents: recentsStore.recents(for: instanceId, chatID: chatId, preferenceStore: preferenceStore),
            excludingFavorites: initialFavKeys,
            query: ""
        ))
    }

    private func refreshFiltered() {
        let favKeys = recentsStore.favoriteKeys(for: instanceId)
        favoriteKeys = favKeys
        rememberedLevelsByKey = recentsStore.rememberedLevelsByKey(
            for: instanceId,
            chatID: chatId,
            preferenceStore: preferenceStore
        )
        sections = AidenModelPickerSection.sections(providers, query: query)
        favorites = recentsStore.favoriteItems(
            providers: providers,
            for: instanceId,
            chatID: chatId,
            query: query,
            preferenceStore: preferenceStore
        )
        recents = AidenModelPickerSection.recentItems(
            providers: providers,
            recents: recentsStore.recents(for: instanceId, chatID: chatId, preferenceStore: preferenceStore),
            excludingFavorites: favKeys,
            query: query
        )
    }

    private func toggleFavorite(providerId: String, modelId: String) {
        guard instanceId != nil else { return }
        haptics?.play(.selection)
        _ = recentsStore.toggleFavorite(providerId: providerId, modelId: modelId, for: instanceId)
        refreshFiltered()
    }

    private var canFavorite: Bool { instanceId != nil }

    var body: some View {
        List {
            if !favorites.isEmpty {
                Section {
                    ForEach(favorites) { item in
                        let isSelected = selectedModelId == item.model.id && selectedProviderId == item.provider.id
                        let activeLevel = AidenModelPickerSection.resolvedThinkingLevel(
                            for: item.model,
                            isSelected: isSelected,
                            selectedLevel: selectedLevel,
                            rememberedLevel: item.thinkingLevel
                        )
                        AidenModelPickerRow(
                            provider: item.provider,
                            model: item.model,
                            showsProviderLead: true,
                            isSelected: isSelected,
                            isFavorite: true,
                            showsFavoriteStar: false,
                            activeLevel: activeLevel,
                            rowIdentifier: "aiden.modelPicker.favorite.\(item.model.id)",
                            effortIdentifier: "aiden.modelPicker.favoriteEffort.\(item.model.id)",
                            onSelectModel: {
                                onSelect(item.provider.id, item.model.id, activeLevel)
                            },
                            onSelectLevel: { level in
                                onSelect(item.provider.id, item.model.id, level)
                            },
                            onToggleFavorite: canFavorite
                                ? { toggleFavorite(providerId: item.provider.id, modelId: item.model.id) }
                                : nil
                        )
                    }
                } header: {
                    AidenModelPickerHeader(title: String(localized: "Favorites"))
                }
                .listRowBackground(AidenSettingsTokens.cardFill(palette))
            }

            if !recents.isEmpty {
                Section {
                    ForEach(recents) { item in
                        let isSelected = selectedModelId == item.model.id && selectedProviderId == item.provider.id
                        let activeLevel = AidenModelPickerSection.resolvedThinkingLevel(
                            for: item.model,
                            isSelected: isSelected,
                            selectedLevel: selectedLevel,
                            rememberedLevel: item.thinkingLevel
                        )
                        AidenModelPickerRow(
                            provider: item.provider,
                            model: item.model,
                            showsProviderLead: true,
                            isSelected: isSelected,
                            isFavorite: false,
                            showsFavoriteStar: false,
                            activeLevel: activeLevel,
                            rowIdentifier: "aiden.modelPicker.recent.\(item.model.id)",
                            effortIdentifier: "aiden.modelPicker.recentEffort.\(item.model.id)",
                            onSelectModel: {
                                onSelect(item.provider.id, item.model.id, activeLevel)
                            },
                            onSelectLevel: { level in
                                onSelect(item.provider.id, item.model.id, level)
                            },
                            onToggleFavorite: canFavorite
                                ? { toggleFavorite(providerId: item.provider.id, modelId: item.model.id) }
                                : nil
                        )
                    }
                } header: {
                    AidenModelPickerHeader(title: String(localized: "Recents"))
                }
                .listRowBackground(AidenSettingsTokens.cardFill(palette))
            }

            ForEach(sections) { section in
                Section {
                    ForEach(section.models) { candidate in
                        let modelKey = AidenModelKey(providerId: section.provider.id, modelId: candidate.id)
                        let isSelected = selectedModelId == candidate.id && selectedProviderId == section.provider.id
                        let isFavorite = favoriteKeys.contains(modelKey)
                        let activeLevel = AidenModelPickerSection.resolvedThinkingLevel(
                            for: candidate,
                            isSelected: isSelected,
                            selectedLevel: selectedLevel,
                            rememberedLevel: rememberedLevelsByKey[modelKey]
                        )
                        AidenModelPickerRow(
                            provider: section.provider,
                            model: candidate,
                            showsProviderLead: false,
                            isSelected: isSelected,
                            isFavorite: isFavorite,
                            showsFavoriteStar: isFavorite,
                            activeLevel: activeLevel,
                            rowIdentifier: "aiden.modelPicker.model.\(candidate.id)",
                            effortIdentifier: "aiden.modelPicker.effort.\(candidate.id)",
                            onSelectModel: {
                                onSelect(section.provider.id, candidate.id, activeLevel)
                            },
                            onSelectLevel: { level in
                                onSelect(section.provider.id, candidate.id, level)
                            },
                            onToggleFavorite: canFavorite
                                ? { toggleFavorite(providerId: section.provider.id, modelId: candidate.id) }
                                : nil
                        )
                    }
                } header: {
                    AidenModelPickerHeader(title: section.provider.label)
                }
                .listRowBackground(AidenSettingsTokens.cardFill(palette))
            }
        }
        .modifier(AidenModelPickerBackground())
        .overlay {
            if sections.isEmpty {
                if query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    AidenPlainNotice("No models available", message: String(localized: "Connect a provider on your computer to pick a model."))
                } else {
                    AidenPlainNotice("No models match", message: String(localized: "Try another name or provider."))
                }
            }
        }
        .searchable(text: $query, prompt: "Search models")
        .navigationTitle(title)
        .navigationBarTitleDisplayMode(.inline)
        .accessibilityIdentifier("aiden.modelPicker")
        .onChange(of: query) { refreshFiltered() }
        .onChange(of: providers) { refreshFiltered() }
        .onChange(of: instanceId) { refreshFiltered() }
        .onChange(of: chatId) { refreshFiltered() }
    }
}

private struct AidenModelPickerBackground: ViewModifier {
    @Environment(\.aidenPalette) private var palette

    func body(content: Content) -> some View {
        content
            .scrollContentBackground(.hidden)
            .background(AidenSettingsTokens.pageBackground(palette).ignoresSafeArea())
    }
}

/// Conditionally adds `.accessibilityAdjustableAction` only when the current
/// model offers multiple thinking levels, so fixed models don't falsely report
/// an adjustable trait to VoiceOver.
private struct AidenModelChipAdjustableModifier: ViewModifier {
    let isAdjustable: Bool
    let onStep: (Int) -> Void

    @ViewBuilder
    func body(content: Content) -> some View {
        if isAdjustable {
            content.accessibilityAdjustableAction { direction in
                switch direction {
                case .increment: onStep(1)
                case .decrement: onStep(-1)
                @unknown default: break
                }
            }
        } else {
            content
        }
    }
}

/// The composer's model chip when the Mac has no Agent Slider.
struct AidenModelPickerChip: View {
    @Environment(\.aidenComposerDoubleTapGuard) private var doubleTapGuard
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?
    let model: AidenChatViewModel
    let accessibilityValue: String
    @State private var isPresented = false

    private var thinkingLevels: [String] {
        model.selectedModel?.thinkingLevels ?? []
    }

    private var isAdjustable: Bool {
        thinkingLevels.count > 1 && model.selectedProviderId != nil && model.selectedModelId != nil
    }

    var body: some View {
        Button {
            if doubleTapGuard?.consumeDriftedDoubleTap() == true { return }
            isPresented = true
        } label: {
            AidenComposerModelChipLabel(
                provider: model.selectedProvider,
                modelID: model.selectedModel?.id,
                modelLabel: model.selectedModel?.label ?? "Model",
                thinkingLevel: thinkingLevels.isEmpty ? nil : model.selectedThinkingLevel,
                allThinkingLevels: thinkingLevels,
                thinkingLabelProvider: { level in
                    model.selectedModel?.thinkingLabel(for: level) ?? level.capitalized
                }
            )
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .popover(isPresented: $isPresented, arrowEdge: .bottom) {
            AidenModelPickerSheet(model: model)
                .frame(idealWidth: 400, idealHeight: 560)
                .presentationCompactAdaptation(.sheet)
        }
        .accessibilityLabel("Model")
        .accessibilityValue(accessibilityValue)
        .accessibilityHint(isAdjustable ? String(localized: "Swipe up or down to adjust thinking effort") : "")
        .modifier(AidenModelChipAdjustableModifier(isAdjustable: isAdjustable) { delta in
            stepThinkingLevel(by: delta)
        })
        .accessibilityIdentifier("aiden.composer.model")
    }

    private func stepThinkingLevel(by delta: Int) {
        guard let providerId = model.selectedProviderId,
              let modelId = model.selectedModelId,
              let nextLevel = AidenThinkingLevelStepper.steppedLevel(
                  current: model.selectedThinkingLevel,
                  in: thinkingLevels,
                  delta: delta
              )
        else { return }
        haptics?.play(.selection)
        AidenModelPickerRecentsStore.shared.record(
            AidenChatModelSelection(providerId: providerId, modelId: modelId, thinkingLevel: nextLevel),
            for: model.owner.instanceId
        )
        model.selectModel(providerId: providerId, modelId: modelId, thinkingLevel: nextLevel)
    }
}

/// One model row with 1-tap selection on the model area, swipe/action
/// favoriting, and an independent inline effort `Menu` on adjustable rows.
/// Stacks vertically at accessibility text sizes so the model name never
/// squeezes beside the effort control.
private struct AidenModelPickerRow: View {
    @Environment(\.aidenPalette) private var palette
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    let provider: AidenProvider
    let model: AidenModel
    let showsProviderLead: Bool
    let isSelected: Bool
    let isFavorite: Bool
    let showsFavoriteStar: Bool
    let activeLevel: String?
    let rowIdentifier: String
    let effortIdentifier: String
    let onSelectModel: () -> Void
    let onSelectLevel: (String) -> Void
    let onToggleFavorite: (() -> Void)?

    private var levels: [String] { model.thinkingLevels ?? [] }
    private var hasLevels: Bool { !levels.isEmpty }
    private var isAdjustable: Bool { levels.count > 1 }
    private var levelLabel: String? {
        guard hasLevels else { return nil }
        return (activeLevel ?? model.effectiveThinkingLevel).map(model.thinkingLabel(for:))
    }

    private var subtitle: String? { showsProviderLead ? provider.label : nil }

    var body: some View {
        Group {
            if dynamicTypeSize.isAccessibilitySize {
                VStack(alignment: .leading, spacing: AidenSpacing.xs) {
                    modelButton
                    effortControl
                }
            } else {
                HStack(spacing: AidenSpacing.s) {
                    modelButton
                    effortControl
                }
            }
        }
        .swipeActions(edge: .trailing, allowsFullSwipe: true) {
            if let onToggleFavorite {
                favoriteSwipeButton(action: onToggleFavorite)
            }
        }
        .swipeActions(edge: .leading, allowsFullSwipe: true) {
            if let onToggleFavorite {
                favoriteSwipeButton(action: onToggleFavorite)
            }
        }
    }

    private var modelButton: some View {
        Button(action: onSelectModel) {
            HStack(spacing: AidenSpacing.s) {
                if showsProviderLead {
                    AidenProviderIcon(
                        providerID: provider.id,
                        providerLabel: provider.label,
                        modelID: model.id,
                        artwork: provider.artwork,
                        size: 18
                    )
                    .accessibilityHidden(true)
                }
                VStack(alignment: .leading, spacing: 2) {
                    Text(model.label)
                        .aidenType(.rowTitle)
                        .fontWeight(isSelected ? .semibold : .regular)
                        .foregroundStyle(palette.foreground)
                    if let subtitle {
                        Text(subtitle)
                            .aidenType(.footnote)
                            .foregroundStyle(palette.secondary)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                if showsFavoriteStar {
                    Image(systemName: "star.fill")
                        .font(.caption2.weight(.semibold))
                        .foregroundStyle(palette.secondary)
                        .accessibilityHidden(true)
                }
                if isSelected {
                    AidenModelPickerCheck()
                }
            }
            .frame(minHeight: AidenSettingsTokens.minimumHitSize)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel(model.label)
        .accessibilityValue(
            [subtitle, levelLabel, isFavorite ? String(localized: "Favorite") : nil]
                .compactMap { $0 }
                .joined(separator: ", ")
        )
        .accessibilityAddTraits(isSelected ? .isSelected : [])
        .accessibilityActions {
            if let onToggleFavorite {
                Button(isFavorite ? String(localized: "Remove from Favorites") : String(localized: "Add to Favorites")) {
                    onToggleFavorite()
                }
            }
            if isAdjustable {
                if let higher = AidenThinkingLevelStepper.steppedLevel(current: activeLevel, in: levels, delta: 1) {
                    Button(String(localized: "Higher Thinking Level")) {
                        onSelectLevel(higher)
                    }
                }
                if let lower = AidenThinkingLevelStepper.steppedLevel(current: activeLevel, in: levels, delta: -1) {
                    Button(String(localized: "Lower Thinking Level")) {
                        onSelectLevel(lower)
                    }
                }
            }
        }
        .accessibilityIdentifier(rowIdentifier)
    }

    @ViewBuilder
    private var effortControl: some View {
        if isAdjustable, let levelLabel {
            Menu {
                ForEach(levels, id: \.self) { level in
                    Button {
                        onSelectLevel(level)
                    } label: {
                        if level == activeLevel {
                            Label(model.thinkingLabel(for: level), systemImage: "checkmark")
                        } else {
                            Text(model.thinkingLabel(for: level))
                        }
                    }
                    .accessibilityIdentifier("aiden.modelPicker.level.\(level)")
                }
            } label: {
                HStack(spacing: AidenSpacing.xs) {
                    Text(levelLabel)
                        .aidenType(.footnote)
                        .fontWeight(isSelected ? .semibold : .medium)
                    Image(systemName: "chevron.up.chevron.down")
                        .font(.caption2.weight(.semibold))
                }
                .foregroundStyle(isSelected ? palette.accent : palette.secondary)
                .padding(.horizontal, dynamicTypeSize.isAccessibilitySize ? 0 : AidenSpacing.s)
                .frame(
                    minWidth: AidenSettingsTokens.minimumHitSize,
                    minHeight: AidenSettingsTokens.minimumHitSize,
                    alignment: dynamicTypeSize.isAccessibilitySize ? .leading : .center
                )
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel("\(model.label) thinking level")
            .accessibilityValue(levelLabel)
            .accessibilityIdentifier(effortIdentifier)
        } else if let levelLabel {
            Text(levelLabel)
                .aidenType(.footnote)
                .foregroundStyle(palette.secondary)
                .accessibilityHidden(true)
        }
    }

    private func favoriteSwipeButton(action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Label(
                isFavorite ? String(localized: "Unfavorite") : String(localized: "Favorite"),
                systemImage: isFavorite ? "star.slash.fill" : "star.fill"
            )
        }
        .tint(palette.warning)
    }
}

private struct AidenModelPickerCheck: View {
    @Environment(\.aidenPalette) private var palette

    var body: some View {
        Image(systemName: "checkmark")
            .aidenType(.rowTitle)
            .fontWeight(.medium)
            .foregroundStyle(palette.accent)
    }
}

private struct AidenModelPickerHeader: View {
    @Environment(\.aidenPalette) private var palette
    let title: String

    var body: some View {
        Text(title)
            .aidenType(.sectionCaption)
            .foregroundStyle(palette.secondary)
            .textCase(nil)
            .accessibilityAddTraits(.isHeader)
    }
}

/// A model's levels. Choosing one puts the chat on the model at that level.
private struct AidenModelPickerLevels: View {
    @Environment(\.aidenPalette) private var palette
    let model: AidenModel
    let selectedLevel: String?
    let onSelect: (String) -> Void

    var body: some View {
        List {
            ForEach(model.thinkingLevels ?? [], id: \.self) { level in
                Button {
                    onSelect(level)
                } label: {
                    HStack {
                        Text(model.thinkingLabel(for: level))
                            .aidenType(.rowTitle)
                            .foregroundStyle(palette.foreground)
                            .frame(maxWidth: .infinity, alignment: .leading)
                        if level == selectedLevel { AidenModelPickerCheck() }
                    }
                    .contentShape(Rectangle())
                }
                .accessibilityLabel(model.thinkingLabel(for: level))
                .accessibilityAddTraits(level == selectedLevel ? .isSelected : [])
                .accessibilityIdentifier("aiden.modelPicker.level.\(level)")
            }
            .listRowBackground(AidenSettingsTokens.cardFill(palette))
        }
        .modifier(AidenModelPickerBackground())
        .navigationTitle(model.label)
        .navigationBarTitleDisplayMode(.inline)
    }
}
