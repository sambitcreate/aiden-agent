import Foundation
import SwiftUI

// MARK: - Contract (revision 35, `chat-visual-viewer-v1`)

/// The light or dark page the Mac draws for the viewer.
enum AidenVisualViewerScheme: String, Hashable, Sendable {
    case light
    case dark

    init(_ colorScheme: ColorScheme) {
        self = colorScheme == .dark ? .dark : .light
    }
}

/// The phone's scheme and theme preset, sent as the document's query.
struct AidenVisualViewerAppearance: Hashable, Sendable {
    let scheme: AidenVisualViewerScheme
    let theme: AidenThemePresetID
}

/// The closed set of messages a viewer page may post on the `aidenVisual`
/// channel. Anything else, including a known type with a malformed field, is
/// ignored.
enum AidenVisualViewerMessage: Equatable, Sendable {
    /// The visual has drawn; the loading indicator can go.
    case ready
    /// A follow-up the visual suggests. It is only ever added to the composer
    /// after the person confirms; it is never sent by itself.
    case prompt(String)
    /// An https link the person is asked about before it opens.
    case openURL(URL)
    /// The page's natural height in points (its visual plus padding). Pages
    /// send it before `ready` and whenever it changes; Macs that predate
    /// inline visuals never send it.
    case resize(CGFloat)

    static let handlerName = "aidenVisual"
    static let maximumPromptCharacters = 2_000
    static let maximumURLLength = 2_048
    /// Far above any height a phone draws; anything larger is malformed.
    static let maximumReportedHeight: Double = 1_000_000

    static func parse(_ body: Any) -> AidenVisualViewerMessage? {
        guard let object = body as? [String: Any],
            let type = object["type"] as? String
        else { return nil }
        switch type {
        case "ready":
            return .ready
        case "resize":
            // A JavaScript boolean bridges as an NSNumber too; only a number counts.
            guard let number = object["height"] as? NSNumber,
                CFGetTypeID(number) != CFBooleanGetTypeID()
            else { return nil }
            let height = number.doubleValue
            guard height.isFinite, height > 0, height <= maximumReportedHeight else { return nil }
            return .resize(CGFloat(height))
        case "prompt":
            guard let raw = object["text"] as? String,
                raw.utf16.count <= maximumPromptCharacters * 4
            else { return nil }
            let text = raw.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !text.isEmpty, text.count <= maximumPromptCharacters else { return nil }
            return .prompt(text)
        case "openUrl":
            guard let raw = object["url"] as? String,
                let url = externalURL(raw)
            else { return nil }
            return .openURL(url)
        default:
            return nil
        }
    }

    /// An absolute https URL with a host and no user info, or nil.
    static func externalURL(_ raw: String) -> URL? {
        guard !raw.isEmpty, raw.utf8.count <= maximumURLLength,
            !raw.unicodeScalars.contains(where: { scalar in
                scalar.properties.isWhitespace
                    || scalar.properties.generalCategory == .control
                    || scalar.properties.generalCategory == .format
            }),
            let components = URLComponents(string: raw),
            components.scheme?.lowercased() == "https",
            let host = components.host, !host.isEmpty,
            components.user == nil,
            components.password == nil,
            let url = components.url
        else { return nil }
        return url
    }

    /// The composer draft after "Add to message": the prompt goes after any
    /// text already there, separated by a blank line.
    static func draft(appending prompt: String, to draft: String) -> String {
        var existing = draft
        while let last = existing.last, last.isWhitespace { existing.removeLast() }
        return existing.isEmpty ? prompt : existing + "\n\n" + prompt
    }
}

/// Allows only the document the viewer loads itself (`about:blank` from
/// `loadHTMLString(_:baseURL: nil)`) and the visual's own `about:srcdoc` or
/// `about:blank` frames. Every other navigation, and every new window, is
/// cancelled.
struct AidenVisualNavigationPolicy: Equatable, Sendable {
    private(set) var hasLoadedDocument = false

    /// `targetIsMainFrame` is nil when the navigation would open a new window.
    mutating func allows(url: URL?, targetIsMainFrame: Bool?) -> Bool {
        guard let targetIsMainFrame, let url else { return false }
        let address = url.absoluteString
        if targetIsMainFrame {
            guard !hasLoadedDocument, address == "about:blank" else { return false }
            hasLoadedDocument = true
            return true
        }
        return address == "about:blank" || address == "about:srcdoc"
    }
}

/// Decides what to do when a web view's content process dies. iOS often
/// reclaims a backgrounded app's content process, so a termination normally
/// just redraws the page, however many times it happens. Only a crash loop,
/// a second termination soon after the last reload, makes the caller stop and
/// show a failure instead of reloading forever.
struct AidenWebContentRecovery: Equatable, Sendable {
    enum Action: Equatable {
        case reload
        case fail
    }

    /// A page that kills its content process does so while loading or right
    /// after, within a second or two of the reload. A reclaim of a
    /// backgrounded app comes minutes apart. 15 seconds sits well clear of
    /// both, so slow devices still count a crash on load as a loop and a
    /// quick background/foreground still earns a fresh reload.
    static let crashLoopWindow: TimeInterval = 15

    private var lastReloadAt: Date?

    mutating func processDidTerminate(at now: Date = Date()) -> Action {
        if let lastReloadAt, now.timeIntervalSince(lastReloadAt) < Self.crashLoopWindow {
            return .fail
        }
        lastReloadAt = now
        return .reload
    }

    /// Call when a different document starts loading, not for a crash
    /// reload of the same one. It forgets the last reload, so the new page
    /// is never judged by the old page's crashes.
    mutating func newDocument() {
        lastReloadAt = nil
    }
}

/// How the viewer got its page.
enum AidenVisualDocumentLoad: Sendable {
    /// Fresh from the Mac.
    case live(String)
    /// The Mac could not answer; this is the last copy the phone saw.
    case cached(String)
    /// Nothing to show; the message says why.
    case failed(String)

    /// A cached copy stands in only when the Mac could not be reached or
    /// failed. An answer that the visual is gone, the request is invalid, or
    /// the device is no longer allowed is shown as it is.
    static func fallsBackToCache(after error: Error) -> Bool {
        if error is URLError { return true }
        switch error as? AidenRemoteClientError {
        case .server(let statusCode, _)?:
            return statusCode >= 500
        case .unexpectedStatus(let statusCode)?:
            return statusCode >= 500
        default:
            return false
        }
    }

    static func failureMessage(for error: Error) -> String {
        if error is URLError {
            return String(localized: "Can't reach your computer. Check the connection and try again.")
        }
        switch error as? AidenRemoteClientError {
        case .server(404, _)?:
            return String(localized: "This visual is no longer available on your computer.")
        case .missingCredential?, .installationChanged?:
            return String(localized: "This visual can't be opened right now.")
        default:
            return String(localized: "Aiden Agent couldn't open this visual.")
        }
    }
}

/// What tapping a visual's row does.
enum AidenVisualRowAction: Equatable, Sendable {
    /// The Mac announces `chat-visual-viewer-v1`: open the visual full screen.
    case openInteractive
    /// Older Macs: the snapshot opens in the image viewer.
    case viewImage
    /// No snapshot and no viewer: the row only shows text.
    case textOnly

    static func resolve(viewerAvailable: Bool, hasSnapshot: Bool) -> AidenVisualRowAction {
        if viewerAvailable { return .openInteractive }
        return hasSnapshot ? .viewImage : .textOnly
    }
}

// MARK: - Inline live visuals

/// Heights for a visual drawn live in its chat row. They match the desktop's
/// inline frame (`MIN_INLINE_VISUAL_HEIGHT`…`MAX_INLINE_VISUAL_HEIGHT`).
enum AidenInlineVisualHeight {
    static let minimum: CGFloat = 64
    static let maximum: CGFloat = 1_600
    /// The skeleton's height for a visual with no snapshot to size it.
    static let placeholder: CGFloat = 180

    static func clamp(_ height: CGFloat) -> CGFloat? {
        guard height.isFinite, height > 0 else { return nil }
        return min(max(height.rounded(.up), minimum), maximum)
    }
}

/// One chat row's live visual, from asking for its page to drawing it. The
/// row shows the snapshot (or a skeleton) until the page has drawn and said
/// how tall it is, then crossfades to the page.
struct AidenInlineVisualState: Equatable, Sendable {
    enum Phase: Equatable, Sendable {
        /// No page: the row shows its snapshot or skeleton.
        case idle
        /// Waiting for the page from the Mac.
        case loading
        /// The page is drawing in a hidden web view.
        case rendering
        /// The page has drawn and reported its height; the row shows it.
        case live
        /// This row stays on its snapshot or text: the page did not load,
        /// stopped responding, or came from a Mac whose page reports no height.
        case unavailable
    }

    private(set) var phase: Phase = .idle
    /// The page's last reported height, clamped. Kept after the page is let
    /// go, so a row that was live keeps its size on the snapshot.
    private(set) var height: CGFloat?
    private(set) var hasBeenLive = false
    /// The page said `ready` without a height: an older Mac, whose pages
    /// can't be sized inline.
    private(set) var reportsNoHeight = false
    private var reportedThisPage = false

    /// A row on a Mac known to send pages without a height: no fetch, no live view.
    static var hostWithoutHeight: AidenInlineVisualState {
        var state = AidenInlineVisualState()
        state.phase = .unavailable
        state.reportsNoHeight = true
        return state
    }

    var isLive: Bool { phase == .live }
    var isAvailable: Bool { phase != .unavailable }

    mutating func beginLoading() {
        guard phase == .idle else { return }
        phase = .loading
    }

    mutating func documentLoaded() {
        guard phase == .loading else { return }
        reportedThisPage = false
        phase = .rendering
    }

    mutating func documentFailed() {
        phase = .unavailable
    }

    /// The page is let go (its slot went to another row, or the row left
    /// the screen). A later slot loads it again.
    mutating func release() {
        guard phase != .unavailable else { return }
        phase = .idle
    }

    mutating func receive(_ message: AidenVisualViewerMessage) {
        switch message {
        case .resize(let raw):
            guard phase == .rendering || phase == .live,
                let clamped = AidenInlineVisualHeight.clamp(raw)
            else { return }
            height = clamped
            reportedThisPage = true
        case .ready:
            guard phase == .rendering else { return }
            // `ready` with no height first: an older Mac's page, which can't be sized inline.
            if reportedThisPage {
                phase = .live
                hasBeenLive = true
            } else {
                phase = .unavailable
                reportsNoHeight = true
            }
        case .prompt, .openURL:
            return
        }
    }

    /// A page that never says ready is shown if it reported a height, and
    /// given up otherwise.
    mutating func renderTimedOut() {
        guard phase == .rendering else { return }
        if reportedThisPage {
            phase = .live
            hasBeenLive = true
        } else {
            phase = .unavailable
        }
    }

    mutating func processFailed() {
        phase = .unavailable
    }
}

/// Which rows may hold a live web view. Web views are heavy, so at most
/// `capacity` rows hold one at a time. A row asks when it scrolls into view;
/// it gets a free slot, else the slot of the least recently seen row that is
/// off screen, else it waits for a holder to leave the screen. Rows let go of
/// their slot when they leave the transcript.
struct AidenLiveVisualBudget: Equatable, Sendable {
    static let defaultCapacity = 2

    let capacity: Int
    /// Slot holders, least recently seen first.
    private(set) var holders: [String] = []
    private var visible: Set<String> = []
    /// Visible rows waiting for a slot, in the order they asked.
    private(set) var waiting: [String] = []

    init(capacity: Int = AidenLiveVisualBudget.defaultCapacity) {
        self.capacity = max(1, capacity)
    }

    func holdsSlot(_ id: String) -> Bool {
        holders.contains(id)
    }

    mutating func setVisible(_ id: String, _ isVisible: Bool) {
        if isVisible {
            visible.insert(id)
            if let index = holders.firstIndex(of: id) {
                holders.remove(at: index)
                holders.append(id)
            } else if holders.count < capacity {
                holders.append(id)
            } else if let victim = holders.firstIndex(where: { !visible.contains($0) }) {
                holders.remove(at: victim)
                holders.append(id)
            } else if !waiting.contains(id) {
                waiting.append(id)
            }
        } else {
            visible.remove(id)
            waiting.removeAll { $0 == id }
            // An off-screen holder keeps its page until a visible row needs the slot.
            if let index = holders.firstIndex(of: id), let next = waiting.first {
                holders.remove(at: index)
                waiting.removeFirst()
                holders.append(next)
            }
        }
    }

    /// The row left the transcript or gave up on its live view.
    mutating func remove(_ id: String) {
        visible.remove(id)
        waiting.removeAll { $0 == id }
        guard let index = holders.firstIndex(of: id) else { return }
        holders.remove(at: index)
        if let next = waiting.first {
            waiting.removeFirst()
            holders.append(next)
        }
    }
}

/// What an inline row lets through from its page. Prompts and links count
/// only within a second of a real touch on that web view, so a page cannot
/// raise a confirmation just because its row scrolled into view. Heights
/// that move less than a point are dropped.
struct AidenInlineVisualGate: Sendable {
    static let touchWindow: Duration = .seconds(1)
    static let minimumHeightChange: CGFloat = 1

    private var lastTouch: ContinuousClock.Instant?
    private var deliveredHeight: CGFloat?

    mutating func touched(at instant: ContinuousClock.Instant) {
        lastTouch = instant
    }

    func admitsAction(at now: ContinuousClock.Instant) -> Bool {
        guard let lastTouch, now >= lastTouch else { return false }
        return now - lastTouch <= Self.touchWindow
    }

    /// A new page starts with no touch and no height: a repeated height counts.
    mutating func newDocument() {
        lastTouch = nil
        deliveredHeight = nil
    }

    /// The height to hand on, or nil when it barely differs from the last one.
    mutating func height(_ height: CGFloat) -> CGFloat? {
        if let deliveredHeight, abs(height - deliveredHeight) < Self.minimumHeightChange { return nil }
        deliveredHeight = height
        return height
    }
}

/// The Mac builds whose viewer pages report no height (older builds),
/// remembered for the app's lifetime so their rows skip the live view and its
/// download. Keyed by instance and app version, so an updated Mac is tried
/// again; only a page fetched fresh from the Mac marks it.
@MainActor
@Observable
final class AidenLiveVisualHostMemory {
    static let shared = AidenLiveVisualHostMemory()

    private var hostsWithoutHeight: Set<String> = []

    func reportsNoHeight(_ hostID: String) -> Bool {
        hostsWithoutHeight.contains(hostID)
    }

    func markNoHeight(_ hostID: String) {
        hostsWithoutHeight.insert(hostID)
    }
}

/// One chat screen's live-visual slots, each row's live state, and the last
/// few pages it loaded. Rows are rebuilt as the transcript scrolls, so their
/// state lives here: a row built again keeps its last live height (no jump)
/// and a row that gave up stays on its snapshot without asking the Mac again.
@MainActor
@Observable
final class AidenLiveVisualSlots {
    private(set) var budget: AidenLiveVisualBudget
    private(set) var states: [String: AidenInlineVisualState] = [:]
    /// The Mac's instance and build, read when it matters: the app version
    /// arrives with the connection, after the screen is made.
    @ObservationIgnored private let hostKey: @MainActor () -> String
    @ObservationIgnored private let hostMemory: AidenLiveVisualHostMemory
    @ObservationIgnored private var documents: [DocumentKey: Document] = [:]
    @ObservationIgnored private var documentOrder: [DocumentKey] = []
    @ObservationIgnored private let maximumDocuments: Int

    private struct DocumentKey: Hashable {
        let visualID: String
        let appearance: AidenVisualViewerAppearance
    }

    /// A page and whether it came from the Mac now, rather than the offline cache.
    struct Document: Equatable, Sendable {
        let html: String
        let isFresh: Bool
    }

    init(
        hostKey: @escaping @MainActor () -> String,
        hostMemory: AidenLiveVisualHostMemory,
        capacity: Int = AidenLiveVisualBudget.defaultCapacity,
        maximumDocuments: Int = 3
    ) {
        self.hostKey = hostKey
        self.hostMemory = hostMemory
        budget = AidenLiveVisualBudget(capacity: capacity)
        self.maximumDocuments = max(1, maximumDocuments)
    }

    /// The row's live state; every row on a Mac whose pages report no height
    /// is unavailable.
    func state(_ id: String) -> AidenInlineVisualState {
        if hostMemory.reportsNoHeight(hostKey()) { return .hostWithoutHeight }
        return states[id] ?? AidenInlineVisualState()
    }

    /// Steps a row's state. A heightless page marks its Mac build only when
    /// `fromFreshDocument`: a cached page may predate the Mac's update.
    func updateState(
        _ id: String,
        fromFreshDocument: Bool = false,
        _ change: (inout AidenInlineVisualState) -> Void
    ) {
        var next = state(id)
        change(&next)
        if next.reportsNoHeight, fromFreshDocument { hostMemory.markNoHeight(hostKey()) }
        if states[id] != next { states[id] = next }
    }

    func holdsSlot(_ id: String) -> Bool {
        budget.holdsSlot(id)
    }

    func setVisible(_ id: String, _ isVisible: Bool) {
        budget.setVisible(id, isVisible)
    }

    func remove(_ id: String) {
        budget.remove(id)
    }

    func document(visualID: String, appearance: AidenVisualViewerAppearance) -> Document? {
        let key = DocumentKey(visualID: visualID, appearance: appearance)
        guard let document = documents[key] else { return nil }
        documentOrder.removeAll { $0 == key }
        documentOrder.append(key)
        return document
    }

    func remember(_ document: Document, visualID: String, appearance: AidenVisualViewerAppearance) {
        let key = DocumentKey(visualID: visualID, appearance: appearance)
        documents[key] = document
        documentOrder.removeAll { $0 == key }
        documentOrder.append(key)
        while documentOrder.count > maximumDocuments {
            documents[documentOrder.removeFirst()] = nil
        }
    }
}

extension EnvironmentValues {
    /// Set by a chat screen whose rows may draw visuals live; nil keeps rows on snapshots.
    @Entry var aidenLiveVisualSlots: AidenLiveVisualSlots?
}

// MARK: - Offline cache

/// The last viewer document per host, device, chat, visual, scheme and theme,
/// in the app's caches directory. File names are SHA-256 digests, so no id
/// reaches the file system. At most `maximumFiles` documents and
/// `maximumBytes` in all; the least recently used go first.
actor AidenVisualDocumentCache {
    struct Key: Hashable, Sendable {
        let instanceId: String
        let deviceId: String
        let chatId: String
        let visualId: String
        let appearance: AidenVisualViewerAppearance

        var fileName: String {
            let parts = [
                instanceId,
                deviceId,
                chatId,
                visualId,
                appearance.scheme.rawValue,
                appearance.theme.rawValue,
            ]
            return aidenSHA256Hex(parts) + ".html"
        }
    }

    static let shared = AidenVisualDocumentCache()
    static let defaultMaximumFiles = 20
    static let defaultMaximumBytes = 40 * 1_048_576

    private let root: URL
    private let maximumFiles: Int
    private let maximumBytes: Int
    private let fileManager: FileManager
    private let now: @Sendable () -> Date

    init(
        root: URL? = nil,
        maximumFiles: Int = AidenVisualDocumentCache.defaultMaximumFiles,
        maximumBytes: Int = AidenVisualDocumentCache.defaultMaximumBytes,
        fileManager: FileManager = .default,
        now: @escaping @Sendable () -> Date = { Date() }
    ) {
        self.maximumFiles = max(1, maximumFiles)
        self.maximumBytes = max(1, maximumBytes)
        self.fileManager = fileManager
        self.now = now
        if let root {
            self.root = root
        } else {
            let caches =
                fileManager.urls(for: .cachesDirectory, in: .userDomainMask).first
                ?? fileManager.temporaryDirectory
            self.root =
                caches
                .appending(path: "AidenOnTheGo", directoryHint: .isDirectory)
                .appending(path: "VisualDocuments-v1", directoryHint: .isDirectory)
        }
    }

    @discardableResult
    func store(_ html: String, for key: Key) -> Bool {
        let data = Data(html.utf8)
        guard !data.isEmpty,
            data.count <= AidenRemoteProtocol.maxVisualDocumentBytes,
            data.count <= maximumBytes
        else { return false }
        let directory = instanceDirectory(key.instanceId)
        let url = directory.appending(path: key.fileName)
        do {
            try fileManager.createDirectory(
                at: directory,
                withIntermediateDirectories: true,
                attributes: [.protectionKey: FileProtectionType.completeUntilFirstUserAuthentication]
            )
            try data.write(to: url, options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
        } catch {
            return false
        }
        try? fileManager.setAttributes([.modificationDate: now()], ofItemAtPath: url.path)
        evict(keeping: url)
        return true
    }

    /// The cached document, which then counts as the most recently used.
    func load(_ key: Key) -> String? {
        let url = instanceDirectory(key.instanceId).appending(path: key.fileName)
        guard let attributes = try? fileManager.attributesOfItem(atPath: url.path),
            let size = (attributes[.size] as? NSNumber)?.intValue,
            size > 0, size <= AidenRemoteProtocol.maxVisualDocumentBytes,
            let data = try? Data(contentsOf: url),
            let html = String(data: data, encoding: .utf8)
        else { return nil }
        try? fileManager.setAttributes([.modificationDate: now()], ofItemAtPath: url.path)
        return html
    }

    /// Whether any document from this paired Mac is saved.
    func hasDocuments(instanceId: String) -> Bool {
        let files =
            (try? fileManager.contentsOfDirectory(
                at: instanceDirectory(instanceId),
                includingPropertiesForKeys: nil
            )) ?? []
        return files.contains { $0.pathExtension == "html" }
    }

    /// Forgets every document from one paired Mac.
    func purge(instanceId: String) {
        try? fileManager.removeItem(at: instanceDirectory(instanceId))
    }

    private func instanceDirectory(_ instanceId: String) -> URL {
        root.appending(path: aidenSHA256Hex(instanceId), directoryHint: .isDirectory)
    }

    private struct Entry {
        let directoryName: String
        let fileName: String
        let url: URL
        let usedAt: Date
        let size: Int
    }

    private func evict(keeping kept: URL) {
        let keptDirectory = kept.deletingLastPathComponent().lastPathComponent
        let keptFile = kept.lastPathComponent
        var entries: [Entry] = []
        let directories = (try? fileManager.contentsOfDirectory(at: root, includingPropertiesForKeys: nil)) ?? []
        for directory in directories {
            let files = (try? fileManager.contentsOfDirectory(at: directory, includingPropertiesForKeys: nil)) ?? []
            for file in files {
                guard let attributes = try? fileManager.attributesOfItem(atPath: file.path) else { continue }
                entries.append(
                    Entry(
                        directoryName: directory.lastPathComponent,
                        fileName: file.lastPathComponent,
                        url: file,
                        usedAt: attributes[.modificationDate] as? Date ?? .distantPast,
                        size: (attributes[.size] as? NSNumber)?.intValue ?? 0
                    ))
            }
        }
        entries.sort { lhs, rhs in
            lhs.usedAt == rhs.usedAt ? lhs.fileName < rhs.fileName : lhs.usedAt < rhs.usedAt
        }
        var count = entries.count
        var bytes = entries.reduce(0) { $0 + $1.size }
        for entry in entries where count > maximumFiles || bytes > maximumBytes {
            if entry.directoryName == keptDirectory, entry.fileName == keptFile { continue }
            try? fileManager.removeItem(at: entry.url)
            count -= 1
            bytes -= entry.size
        }
    }
}
