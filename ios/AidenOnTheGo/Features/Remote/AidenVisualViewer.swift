import SwiftUI
import UIKit.UIGestureRecognizerSubclass
import WebKit

// MARK: - Viewer

/// One visual full screen in a locked-down web view (revision 35). The page
/// comes from the Mac in the phone's own theme and scheme; it reaches native
/// code only through the `aidenVisual` message channel.
struct AidenVisualViewer: View {
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.aidenThemePreset) private var themePreset
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.dismiss) private var dismiss

    let title: String
    let loadDocument: (AidenVisualViewerAppearance) async -> AidenVisualDocumentLoad
    /// Appends a confirmed prompt to the chat composer; nil ignores prompts
    /// (a read-only chat).
    var onAddToMessage: ((String) -> Void)? = nil
    /// Closes the viewer and opens the snapshot in the image viewer.
    var onViewImage: (() -> Void)? = nil

    @State private var phase: Phase = .loading
    @State private var documentID = 0
    @State private var isPageReady = false
    @State private var pendingPrompt: String?
    @State private var pendingLink: URL?
    @State private var attempt = 0

    private enum Phase {
        case loading
        case document(html: String, outdated: Bool)
        case failed(String)
    }

    private struct LoadKey: Hashable {
        let appearance: AidenVisualViewerAppearance
        let attempt: Int
    }

    private var appearance: AidenVisualViewerAppearance {
        AidenVisualViewerAppearance(scheme: AidenVisualViewerScheme(colorScheme), theme: themePreset)
    }

    var body: some View {
        NavigationStack {
            content
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .background(palette.canvas.ignoresSafeArea())
                .navigationTitle(title)
                .navigationBarTitleDisplayMode(.inline)
                .toolbarBackground(palette.canvas, for: .navigationBar)
                .toolbar {
                    ToolbarItem(placement: .topBarLeading) {
                        Button("Done") { dismiss() }
                            .accessibilityLabel("Close \(title)")
                    }
                    if let onViewImage {
                        ToolbarItem(placement: .topBarTrailing) {
                            Button {
                                onViewImage()
                                dismiss()
                            } label: {
                                Label("View image", systemImage: "photo")
                            }
                            .accessibilityHint("Opens the snapshot in the image viewer")
                        }
                    }
                }
        }
        .task(id: LoadKey(appearance: appearance, attempt: attempt)) {
            await load(appearance)
        }
        .aidenOpenLinkConfirmation($pendingLink)
    }

    @ViewBuilder
    private var content: some View {
        switch phase {
        case .loading:
            ProgressView()
                .tint(palette.secondary)
                .accessibilityLabel("Loading \(title)")
        case .failed(let message):
            failure(message)
        case .document(let html, let outdated):
            AidenVisualWebView(
                html: html,
                documentID: documentID,
                onMessage: handle,
                onProcessFailure: { phase = .failed(String(localized: "This visual stopped responding.")) }
            )
            .opacity(isPageReady ? 1 : 0)
            .overlay {
                if !isPageReady {
                    ProgressView()
                        .tint(palette.secondary)
                        .accessibilityLabel("Loading \(title)")
                }
            }
            .safeAreaInset(edge: .top, spacing: 0) {
                if outdated { outdatedNote }
            }
            .safeAreaInset(edge: .bottom, spacing: 0) {
                if let pendingPrompt { promptBar(pendingPrompt) }
            }
            .animation(reduceMotion ? nil : .easeOut(duration: 0.2), value: isPageReady)
            .animation(reduceMotion ? nil : .easeOut(duration: 0.2), value: pendingPrompt)
            .task(id: documentID) {
                // A page that never reports ready still shows itself.
                try? await Task.sleep(for: .seconds(4))
                guard !Task.isCancelled else { return }
                isPageReady = true
            }
        }
    }

    private var outdatedNote: some View {
        Label("May be out of date. Your computer couldn't be reached.", systemImage: "clock.arrow.circlepath")
            .font(.caption)
            .foregroundStyle(palette.secondary)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, 16)
            .padding(.vertical, 8)
            .background(palette.raised)
            .accessibilityElement(children: .combine)
    }

    private func failure(_ message: String) -> some View {
        VStack(spacing: 14) {
            Image(systemName: "exclamationmark.triangle")
                .font(.title2)
                .foregroundStyle(palette.warning)
                .accessibilityHidden(true)
            Text(message)
                .font(.callout)
                .foregroundStyle(palette.foreground)
                .multilineTextAlignment(.center)
            Button {
                attempt += 1
            } label: {
                Text("Retry")
                    .font(.callout.weight(.semibold))
                    .padding(.horizontal, 18)
                    .padding(.vertical, 9)
            }
            .buttonStyle(AidenSolidFillButtonStyle(shape: Capsule()))
            if let onViewImage {
                Button("View image") {
                    onViewImage()
                    dismiss()
                }
                .font(.callout)
                .foregroundStyle(palette.accent)
            }
        }
        .padding(24)
    }

    private func promptBar(_ prompt: String) -> some View {
        AidenVisualPromptCard(
            prompt: prompt,
            onDismiss: { pendingPrompt = nil },
            onAdd: { addToMessage(prompt) }
        )
        .padding(.horizontal, 12)
        .padding(.bottom, 8)
        .transition(reduceMotion ? .opacity : .move(edge: .bottom).combined(with: .opacity))
    }

    private func addToMessage(_ prompt: String) {
        pendingPrompt = nil
        onAddToMessage?(prompt)
        dismiss()
    }

    private func handle(_ message: AidenVisualViewerMessage) {
        switch message {
        case .ready:
            isPageReady = true
        case .prompt(let text):
            // A newer suggestion replaces one still waiting.
            guard onAddToMessage != nil else { return }
            pendingPrompt = text
        case .openURL(let url):
            pendingLink = url
        case .resize:
            // Full screen, the page scrolls inside the viewer.
            return
        }
    }

    private func load(_ appearance: AidenVisualViewerAppearance) async {
        isPageReady = false
        pendingPrompt = nil
        phase = .loading
        let result = await loadDocument(appearance)
        guard !Task.isCancelled else { return }
        switch result {
        case .live(let html):
            documentID += 1
            phase = .document(html: html, outdated: false)
        case .cached(let html):
            documentID += 1
            phase = .document(html: html, outdated: true)
        case .failed(let message):
            phase = .failed(message)
        }
    }
}

// MARK: - Suggested follow-up

/// A follow-up a visual suggests, quoted for the person to add to the
/// composer or dismiss. Nothing is sent by itself.
struct AidenVisualPromptCard: View {
    @Environment(\.aidenPalette) private var palette
    let prompt: String
    let onDismiss: () -> Void
    let onAdd: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text("Suggested follow-up")
                .font(.caption.weight(.semibold))
                .foregroundStyle(palette.secondary)
            Text(prompt)
                .font(.callout)
                .foregroundStyle(palette.foreground)
                .lineLimit(6)
                .frame(maxWidth: .infinity, alignment: .leading)
            HStack(spacing: 12) {
                Spacer(minLength: 0)
                Button("Dismiss", action: onDismiss)
                    .font(.callout)
                    .foregroundStyle(palette.secondary)
                    .frame(minHeight: 44)
                Button(action: onAdd) {
                    Text("Add to message")
                        .font(.callout.weight(.semibold))
                        .padding(.horizontal, 16)
                        .padding(.vertical, 9)
                }
                .buttonStyle(AidenSolidFillButtonStyle(shape: Capsule()))
            }
        }
        .padding(14)
        .background(palette.raised, in: RoundedRectangle(cornerRadius: 18, style: .continuous))
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Suggested follow-up")
    }
}

// MARK: - Web view

/// A `WKWebView` that loads one HTML string with no base URL, keeps nothing
/// on disk, opens no windows, follows no links, and hears only main-frame
/// `aidenVisual` messages. Inline in a chat row it does not scroll, so the
/// transcript keeps the vertical drag; the row sizes it from the page's
/// reported height, and prompts and links count only right after a touch on
/// it (`AidenInlineVisualGate`).
struct AidenVisualWebView: UIViewRepresentable {
    let html: String
    /// Changes whenever a new document should replace the loaded one.
    let documentID: Int
    var isInline = false
    let onMessage: (AidenVisualViewerMessage) -> Void
    /// Called when the content process keeps dying and the page is given up.
    let onProcessFailure: () -> Void

    func makeCoordinator() -> AidenVisualWebViewCoordinator {
        AidenVisualWebViewCoordinator(isInline: isInline, onMessage: onMessage, onProcessFailure: onProcessFailure)
    }

    func makeUIView(context: Context) -> WKWebView {
        let webView = Self.makeWebView(coordinator: context.coordinator)
        context.coordinator.load(html, documentID: documentID, in: webView)
        return webView
    }

    /// Inline, the viewer's root never scrolls: a visual taller than the row
    /// is cut off (the expand button shows all of it), and a drag on it
    /// always moves the transcript.
    static let inlineLayoutScript = """
        if (window.top === window) {
          const style = document.createElement("style");
          style.textContent = "#root { overflow: hidden !important; overscroll-behavior: auto !important; }";
          document.documentElement.appendChild(style);
        }
        """

    /// The locked-down web view, wired to `coordinator`; nothing loaded yet.
    static func makeWebView(coordinator: AidenVisualWebViewCoordinator) -> WKWebView {
        let configuration = WKWebViewConfiguration()
        configuration.websiteDataStore = .nonPersistent()
        configuration.defaultWebpagePreferences.allowsContentJavaScript = true
        configuration.preferences.javaScriptCanOpenWindowsAutomatically = false
        configuration.mediaTypesRequiringUserActionForPlayback = .all
        configuration.allowsAirPlayForMediaPlayback = false
        configuration.allowsPictureInPictureMediaPlayback = false
        configuration.dataDetectorTypes = []
        let contentController = WKUserContentController()
        contentController.add(
            AidenVisualScriptMessageProxy(target: coordinator),
            name: AidenVisualViewerMessage.handlerName
        )
        if coordinator.isInline {
            contentController.addUserScript(
                WKUserScript(
                    source: AidenVisualWebView.inlineLayoutScript,
                    injectionTime: .atDocumentStart,
                    forMainFrameOnly: true
                ))
        }
        configuration.userContentController = contentController

        let webView = WKWebView(frame: .zero, configuration: configuration)
        webView.navigationDelegate = coordinator
        webView.uiDelegate = coordinator
        webView.allowsLinkPreview = false
        webView.allowsBackForwardNavigationGestures = false
        webView.isOpaque = false
        webView.backgroundColor = .clear
        webView.scrollView.backgroundColor = .clear
        if coordinator.isInline {
            webView.scrollView.isScrollEnabled = false
            webView.scrollView.bounces = false
            webView.scrollView.contentInsetAdjustmentBehavior = .never
            webView.addGestureRecognizer(
                AidenTouchRecorder { [weak coordinator] in
                    coordinator?.recordTouch()
                })
        }
        return webView
    }

    func updateUIView(_ webView: WKWebView, context: Context) {
        context.coordinator.onMessage = onMessage
        context.coordinator.onProcessFailure = onProcessFailure
        if context.coordinator.loadedDocumentID != documentID {
            context.coordinator.load(html, documentID: documentID, in: webView)
        }
    }

    static func dismantleUIView(_ webView: WKWebView, coordinator: AidenVisualWebViewCoordinator) {
        // The content controller retains its handlers; removing them breaks
        // the controller -> proxy chain as the view goes away.
        webView.configuration.userContentController.removeAllScriptMessageHandlers()
        webView.stopLoading()
        webView.navigationDelegate = nil
        webView.uiDelegate = nil
        coordinator.stopDelivering()
    }
}

@MainActor
final class AidenVisualWebViewCoordinator: NSObject, WKNavigationDelegate, WKUIDelegate {
    /// About one frame: heights are handed on at most this often.
    static let resizeInterval: Duration = .milliseconds(16)

    let isInline: Bool
    var onMessage: (AidenVisualViewerMessage) -> Void
    var onProcessFailure: () -> Void
    private(set) var loadedDocumentID: Int?
    private var loadedHTML: String?
    private var navigationPolicy = AidenVisualNavigationPolicy()
    private var recovery = AidenWebContentRecovery()
    private var gate = AidenInlineVisualGate()
    private weak var webView: WKWebView?
    private var pendingHeight: CGFloat?
    private var resizeFlush: Task<Void, Never>?
    private let clock = ContinuousClock()

    init(
        isInline: Bool = false,
        onMessage: @escaping (AidenVisualViewerMessage) -> Void,
        onProcessFailure: @escaping () -> Void
    ) {
        self.isInline = isInline
        self.onMessage = onMessage
        self.onProcessFailure = onProcessFailure
    }

    /// A finger went down on (or lifted from) the inline web view.
    func recordTouch() {
        gate.touched(at: clock.now)
    }

    func stopDelivering() {
        resizeFlush?.cancel()
        resizeFlush = nil
        pendingHeight = nil
        onMessage = { _ in }
    }

    func load(_ html: String, documentID: Int, in webView: WKWebView) {
        // A crash reload keeps the same document, so it still counts
        // toward spotting a crash loop.
        if documentID != loadedDocumentID { recovery.newDocument() }
        loadedDocumentID = documentID
        loadedHTML = html
        navigationPolicy = AidenVisualNavigationPolicy()
        // A new page reports its height again from scratch, even an equal one.
        gate.newDocument()
        resizeFlush?.cancel()
        resizeFlush = nil
        pendingHeight = nil
        self.webView = webView
        webView.loadHTMLString(html, baseURL: nil)
    }

    /// The person is working this web view without touching it: VoiceOver or
    /// Switch Control focus, or keyboard focus, is inside it. Assistive
    /// activation of a link or button produces no touch.
    private var hasAssistiveFocus: Bool {
        guard let webView else { return false }
        for technology in [
            UIAccessibility.AssistiveTechnologyIdentifier.notificationVoiceOver, .notificationSwitchControl,
        ] {
            if let element = UIAccessibility.focusedElement(using: technology), Self.element(element, isInside: webView)
            {
                return true
            }
        }
        if let focused = webView.window?.windowScene?.focusSystem?.focusedItem as? UIView,
            focused.isDescendant(of: webView)
        {
            return true
        }
        return Self.firstResponder(in: webView)
    }

    private static func element(_ element: Any, isInside webView: WKWebView) -> Bool {
        var current: Any? = element
        for _ in 0..<64 {
            if let view = current as? UIView { return view.isDescendant(of: webView) }
            // Web content's elements aren't `UIAccessibilityElement`s, but
            // they answer the same container question up to the web view.
            let container = NSSelectorFromString("accessibilityContainer")
            guard let object = current as? NSObject, object.responds(to: container) else { return false }
            current = object.perform(container)?.takeUnretainedValue()
        }
        return false
    }

    private static func firstResponder(in view: UIView) -> Bool {
        if view.isFirstResponder { return true }
        return view.subviews.contains { firstResponder(in: $0) }
    }

    func receive(_ message: WKScriptMessage) {
        guard message.name == AidenVisualViewerMessage.handlerName,
            message.frameInfo.isMainFrame,
            let parsed = AidenVisualViewerMessage.parse(message.body)
        else { return }
        deliver(parsed)
    }

    /// Heights wait for the next frame, so a burst becomes one; anything else
    /// first hands on the waiting height, so `ready` always follows it.
    func deliver(_ message: AidenVisualViewerMessage) {
        switch message {
        case .resize(let height):
            pendingHeight = height
            guard resizeFlush == nil else { return }
            resizeFlush = Task { [weak self] in
                try? await Task.sleep(for: Self.resizeInterval)
                guard !Task.isCancelled else { return }
                self?.flushHeight()
            }
        case .prompt, .openURL:
            // Inline, only a page the person just touched may ask.
            if isInline, !gate.admitsAction(at: clock.now), !hasAssistiveFocus { return }
            flushHeight()
            onMessage(message)
        case .ready:
            flushHeight()
            onMessage(message)
        }
    }

    private func flushHeight() {
        resizeFlush?.cancel()
        resizeFlush = nil
        guard let height = pendingHeight else { return }
        pendingHeight = nil
        if let delivered = gate.height(height) { onMessage(.resize(delivered)) }
    }

    func webView(
        _ webView: WKWebView,
        decidePolicyFor navigationAction: WKNavigationAction
    ) async -> WKNavigationActionPolicy {
        navigationPolicy.allows(
            url: navigationAction.request.url,
            targetIsMainFrame: navigationAction.targetFrame?.isMainFrame
        ) ? .allow : .cancel
    }

    func webView(
        _ webView: WKWebView,
        createWebViewWith configuration: WKWebViewConfiguration,
        for navigationAction: WKNavigationAction,
        windowFeatures: WKWindowFeatures
    ) -> WKWebView? {
        nil
    }

    func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
        // Redraw the same document whenever the content process is
        // reclaimed; a page that kills it again right after the reload is
        // a crash loop and shows Retry instead.
        guard let loadedHTML, let loadedDocumentID else { return }
        switch recovery.processDidTerminate() {
        case .reload:
            load(loadedHTML, documentID: loadedDocumentID, in: webView)
        case .fail:
            onProcessFailure()
        }
    }
}

/// Notes each touch on the inline web view, from finger down to lift, without
/// taking part in its gestures: it recognizes alongside every other one and
/// never claims a touch, so the page and the transcript see them all.
private final class AidenTouchRecorder: UIGestureRecognizer, UIGestureRecognizerDelegate {
    private let onTouch: @MainActor () -> Void

    init(onTouch: @escaping @MainActor () -> Void) {
        self.onTouch = onTouch
        super.init(target: nil, action: nil)
        cancelsTouchesInView = false
        delaysTouchesBegan = false
        delaysTouchesEnded = false
        delegate = self
    }

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent) {
        onTouch()
    }

    override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent) {
        onTouch()
    }

    // It never recognizes, so it never takes a gesture from the page or the
    // transcript; it fails only once the fingers lift, having seen them all.
    override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent) {
        onTouch()
        state = .failed
    }

    override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent) {
        state = .failed
    }

    func gestureRecognizer(
        _ gestureRecognizer: UIGestureRecognizer,
        shouldRecognizeSimultaneouslyWith otherGestureRecognizer: UIGestureRecognizer
    ) -> Bool {
        true
    }
}

/// Holds the coordinator weakly so the content controller's strong reference
/// to its handler never keeps the viewer alive.
@MainActor
private final class AidenVisualScriptMessageProxy: NSObject, WKScriptMessageHandler {
    weak var target: AidenVisualWebViewCoordinator?

    init(target: AidenVisualWebViewCoordinator) {
        self.target = target
    }

    func userContentController(
        _ userContentController: WKUserContentController,
        didReceive message: WKScriptMessage
    ) {
        target?.receive(message)
    }
}
