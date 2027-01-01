import AVFoundation
import SwiftUI
import UIKit

struct AidenDiscoveredAgent: Identifiable, Equatable {
    let id: String
    let name: String
    let endpoint: String?
}

enum AidenPairingAlertCopy {
    static let fallbackMessage = String(localized: "Make a new code in Settings, then Connections, on your computer and try again.")
}

enum AidenDesktopDownloadLinks {
    static let macURL = URL(string: "https://chatwithaiden.com/")!
    static let linuxURL = URL(string: "https://github.com/sambitcreate/aiden-agent")!
    static let serverURL = URL(string: "https://github.com/sambitcreate/aiden-agent")!
}

enum AidenPairingSubmission: Equatable, Sendable {
    case payload(String)
    case manual(endpoint: URL, code: String)
}

enum AidenPairingInputError: Error, Equatable, Sendable {
    case missingAddress
    case insecureAddress
    case invalidAddress
    case missingCode
    case invalidCode

    var isAddressError: Bool {
        switch self {
        case .missingAddress, .insecureAddress, .invalidAddress: true
        case .missingCode, .invalidCode: false
        }
    }

    var message: String {
        switch self {
        case .missingAddress: String(localized: "Enter the address shown on your computer.")
        case .insecureAddress: String(localized: "Use an HTTPS address. Copy the address shown on your computer.")
        case .invalidAddress: String(localized: "Enter a valid computer address, including the port if one is shown.")
        case .missingCode: String(localized: "Enter the setup code shown on your computer.")
        case .invalidCode: String(localized: "Enter the 20-character setup code shown on your computer.")
        }
    }
}

enum AidenPairingInputParser {
    private static let allowedCodeScalars = Set(AidenRemoteClient.manualPairingCodeAlphabet)

    /// Detects a full one-time pairing payload pasted into either input field.
    static func fullPayload(from raw: String) -> String? {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return nil }
        guard trimmed.hasPrefix("{")
            || trimmed.hasPrefix("aiden-otg:")
            || trimmed.hasPrefix("aiden-pair:") else {
            return nil
        }
        guard let data = trimmed.data(using: .utf8),
              (try? AidenRemoteJSONDecoder.decodePairingPayload(from: data)) != nil else {
            return trimmed.hasPrefix("{") ? trimmed : nil
        }
        return trimmed
    }

    /// Normalizes a canonical URL or bare host[:port] (e.g. `mac.local:49220` or
    /// `mac.tailnet.ts.net`) into a validated canonical `https://.../api/aiden/v1` URL.
    /// Rejects plaintext `http://` and malformed endpoints.
    static func normalizedEndpointURL(from raw: String) -> URL? {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return nil }
        if isCanonicalAidenEndpoint(trimmed) {
            return URL(string: trimmed)
        }
        let lowercased = trimmed.lowercased()
        if lowercased.hasPrefix("http://") {
            return nil
        }

        var candidate = trimmed
        if !candidate.contains("://") {
            candidate = "https://\(candidate)"
        }
        while candidate.hasSuffix("/") {
            candidate.removeLast()
        }
        if !candidate.hasSuffix(AidenRemoteProtocol.basePath) {
            candidate += AidenRemoteProtocol.basePath
        }
        guard isCanonicalAidenEndpoint(candidate) else { return nil }
        return URL(string: candidate)
    }

    /// Formats a 20-character Crockford Base32 manual pairing code as 4-character
    /// groups without mangling a pasted JSON/URI payload.
    static func formattedManualCodeInput(_ value: String) -> String {
        let trimmed = value.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.hasPrefix("{") || trimmed.hasPrefix("aiden-") {
            return value
        }
        guard AidenRemoteClient.isManualPairingCodeInput(value) else { return value }
        let characters = value
            .uppercased()
            .filter { $0 != "-" && $0 != " " }
            .prefix(20)
        guard characters.allSatisfy(allowedCodeScalars.contains) else { return value }
        return stride(from: 0, to: characters.count, by: 4).map { start in
            let lower = characters.index(characters.startIndex, offsetBy: start)
            let upper = characters.index(
                lower,
                offsetBy: min(4, characters.count - start),
                limitedBy: characters.endIndex
            ) ?? characters.endIndex
            return String(characters[lower..<upper])
        }.joined(separator: "-")
    }

    /// Resolves whether the current Address + Code fields can be submitted as a
    /// full pasted payload or as a manual endpoint + setup code pair.
    static func submission(address: String, code: String) -> Result<AidenPairingSubmission, AidenPairingInputError> {
        if let payload = fullPayload(from: code) ?? fullPayload(from: address) {
            return .success(.payload(payload))
        }
        let address = address.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !address.isEmpty else { return .failure(.missingAddress) }
        guard !address.lowercased().hasPrefix("http://") else { return .failure(.insecureAddress) }
        guard let endpoint = normalizedEndpointURL(from: address) else { return .failure(.invalidAddress) }

        guard !code.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return .failure(.missingCode) }
        guard (try? AidenRemoteClient.normalizeManualPairingCode(code)) != nil else { return .failure(.invalidCode) }
        return .success(.manual(endpoint: endpoint, code: code))
    }

    /// Compact display form for a Bonjour-resolved endpoint (`host:port`).
    static func compactDisplayAddress(_ endpoint: String) -> String {
        var value = endpoint
        if value.hasPrefix("https://") {
            value.removeFirst("https://".count)
        }
        if value.hasSuffix(AidenRemoteProtocol.basePath) {
            value.removeLast(AidenRemoteProtocol.basePath.count)
        }
        return value
    }
}

enum AidenDiscoveryIdentity {
    static func instanceID(fromTXTRecord data: Data?) -> String? {
        guard let data,
              let value = NetService.dictionary(fromTXTRecord: data)["instance"],
              let instanceID = String(data: value, encoding: .utf8),
              !instanceID.isEmpty,
              instanceID.unicodeScalars.count <= AidenRemoteProtocol.maxIdentifierLength,
              instanceID.unicodeScalars.allSatisfy({
                  CharacterSet.alphanumerics.contains($0)
                      || CharacterSet(charactersIn: "_-").contains($0)
              }) else { return nil }
        return instanceID
    }
}

final class AidenDiscoveryModel: NSObject, ObservableObject, NetServiceBrowserDelegate, NetServiceDelegate {
    @Published private(set) var agents: [AidenDiscoveredAgent] = []
    @Published private(set) var isSearching = false

    private let browser = NetServiceBrowser()
    private var services: [String: NetService] = [:]

    override init() {
        super.init()
        browser.delegate = self
    }

    func start() {
        guard !isSearching else { return }
        isSearching = true
        browser.searchForServices(ofType: "_aiden-agent._tcp.", inDomain: "local.")
    }

    func stop() {
        browser.stop()
        isSearching = false
    }

    func netServiceBrowserWillSearch(_ browser: NetServiceBrowser) {
        isSearching = true
    }

    func netServiceBrowserDidStopSearch(_ browser: NetServiceBrowser) {
        isSearching = false
    }

    func netServiceBrowser(
        _ browser: NetServiceBrowser,
        didNotSearch errorDict: [String: NSNumber]
    ) {
        isSearching = false
    }

    func netServiceBrowser(
        _ browser: NetServiceBrowser,
        didFind service: NetService,
        moreComing: Bool
    ) {
        services[service.name] = service
        service.delegate = self
        service.resolve(withTimeout: 5)
        if !moreComing { publish() }
    }

    func netServiceBrowser(
        _ browser: NetServiceBrowser,
        didRemove service: NetService,
        moreComing: Bool
    ) {
        services[service.name] = nil
        if !moreComing { publish() }
    }

    func netServiceDidResolveAddress(_ sender: NetService) {
        publish()
    }

    private func publish() {
        agents = services.values.map { service in
            let endpoint: String?
            if let hostName = service.hostName?.trimmingCharacters(in: CharacterSet(charactersIn: ".")),
               !hostName.isEmpty,
               service.port > 0 {
                endpoint = "https://\(hostName):\(service.port)\(AidenRemoteProtocol.basePath)"
            } else {
                endpoint = nil
            }
            return AidenDiscoveredAgent(
                id: AidenDiscoveryIdentity.instanceID(fromTXTRecord: service.txtRecordData())
                    ?? "\(service.domain)|\(service.type)|\(service.name)",
                name: service.name,
                endpoint: endpoint
            )
        }
        .sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
    }
}

/// Calm zero-computer empty state shared across the shell tabs.
struct AidenNoComputersEmptyView: View {
    enum Surface {
        case inbox
        case bots
        case workspaces
        case chats

        var description: String {
            switch self {
            case .inbox:
                String(localized: "Connect a Mac, Linux desktop, or server running Aiden to access your workspaces and Bots.")
            case .bots:
                String(localized: "Connect a computer running Aiden to see and chat with your Bots.")
            case .workspaces:
                String(localized: "Connect a computer running Aiden to browse workspaces and start chats.")
            case .chats:
                String(localized: "Connect a computer running Aiden to see your chats.")
            }
        }
    }

    let surface: Surface
    let onAddComputer: () -> Void

    @Environment(\.aidenPalette) private var palette

    var body: some View {
        VStack(spacing: AidenSpacing.l) {
            Image(systemName: "point.3.connected.trianglepath.dotted")
                .font(.system(size: 22, weight: .medium))
                .foregroundStyle(palette.secondary)
                .frame(width: 48, height: 48)
                .background(palette.sidebar, in: RoundedRectangle(cornerRadius: AidenRadius.control, style: .continuous))
                .accessibilityHidden(true)

            VStack(spacing: AidenSpacing.s) {
                Text("No computers connected")
                    .font(.title3.bold())
                    .foregroundStyle(palette.foreground)
                    .multilineTextAlignment(.center)
                Text(surface.description)
                    .font(.subheadline)
                    .foregroundStyle(palette.secondary)
                    .multilineTextAlignment(.center)
                    .fixedSize(horizontal: false, vertical: true)
            }
            .frame(maxWidth: 320)

            Button(action: onAddComputer) {
                Text("Add Computer")
                    .font(.headline)
                    .padding(.horizontal, AidenSpacing.xl)
                    .foregroundStyle(palette.onFillAccent)
            }
            .controlSize(.large)
            .aidenSolidFillTint()
            .buttonStyle(.glassProminent)
            .padding(.top, AidenSpacing.xs)
        }
        .padding(.horizontal, AidenSpacing.xxl)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(palette.canvas.ignoresSafeArea())
    }
}

/// A computer found on this Wi-Fi: a desktop symbol, its name and "Use",
/// which fills the address and moves to the code.
struct AidenNearbyComputerRow: View {
    let agent: AidenDiscoveredAgent
    let isSelected: Bool
    let onUse: () -> Void

    @Environment(\.aidenPalette) private var palette

    var body: some View {
        AidenSettingsRow(
            icon: "desktopcomputer",
            title: "\(agent.name)",
            action: onUse
        ) {
            if isSelected {
                Image(systemName: "checkmark")
                    .aidenType(.rowValue)
                    .fontWeight(.semibold)
                    .foregroundStyle(palette.accent)
                    .accessibilityHidden(true)
            } else if agent.endpoint == nil {
                ProgressView()
                    .accessibilityHidden(true)
            } else {
                Text("Use")
                    .aidenType(.rowValue)
                    .foregroundStyle(palette.accent)
                    .accessibilityHidden(true)
            }
        }
        .disabled(agent.endpoint == nil)
        .accessibilityLabel(Text(verbatim: agent.name))
        .accessibilityValue(
            isSelected ? Text("Selected")
                : agent.endpoint.map { Text(verbatim: AidenPairingInputParser.compactDisplayAddress($0)) }
                    ?? Text("Finding its address")
        )
        .accessibilityHint(isSelected ? Text("") : Text("Fills in this computer's address"))
        .accessibilityAddTraits(isSelected ? .isSelected : [])
    }
}

/// Connecting a computer, as one full-screen flow: whether Aiden is installed,
/// where to get it, the code to scan, and the address and code to type.
struct AidenPairingView: View {
    private enum Route: Hashable {
        case getDesktop
        case scan
        case manual
    }

    private enum Field: Hashable {
        case address
        case code
    }

    let coordinator: AidenRemoteCoordinator
    var onClose: (() -> Void)?
    var onPaired: (() -> Void)?

    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.accessibilityVoiceOverEnabled) private var voiceOverIsOn
    @Environment(\.verticalSizeClass) private var verticalSizeClass
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @Environment(\.openURL) private var openURL
    @Environment(AidenAppearanceStore.self) private var appearance

    @StateObject private var discovery = AidenDiscoveryModel()
    /// Kept from the start: pairing changes what the caller would pass.
    @State private var showsDesktopCheck: Bool
    @State private var path: [Route] = []
    @State private var addressInput = ""
    @State private var codeInput = ""
    @State private var selectedAgentID: String?
    @State private var camera: AidenPairingCamera = .asking
    /// The scan page is on screen, so the camera may run.
    @State private var isScanShowing = false
    @State private var scan = AidenScanModel()
    @State private var frameCenter = CGPoint.zero
    /// A field to focus once it is on screen; see `focusField(_:)`.
    @State private var pendingFocus: Field?
    @State private var attempt: AidenPairingAttemptModel
    @State private var hapticScope: UUID
    @FocusState private var focusedField: Field?
    #if DEBUG
    private let demo = AidenDemoPairingCamera.requested()
    #endif

    init(
        coordinator: AidenRemoteCoordinator,
        showsDesktopCheck: Bool = false,
        onClose: (() -> Void)? = nil,
        onPaired: (() -> Void)? = nil
    ) {
        self.coordinator = coordinator
        self.onClose = onClose
        self.onPaired = onPaired
        let hapticScope = UUID()
        var attempt = AidenPairingAttemptModel(coordinator: coordinator, hapticScope: hapticScope)
        #if DEBUG
        if let demo { attempt = demo.attempts(coordinator: coordinator, hapticScope: hapticScope) }
        #endif
        _showsDesktopCheck = State(initialValue: showsDesktopCheck)
        _hapticScope = State(initialValue: hapticScope)
        _attempt = State(initialValue: attempt)
    }

    var body: some View {
        NavigationStack(path: $path) {
            Group {
                if showsDesktopCheck {
                    desktopCheckPage
                } else {
                    scanPage
                }
            }
            .navigationDestination(for: Route.self) { route in
                switch route {
                case .getDesktop: getDesktopPage
                case .scan: scanPage
                case .manual: manualPage(nil)
                }
            }
        }
        .background(AidenSettingsTokens.pageBackground(palette).ignoresSafeArea())
        // Light bars over the camera. An app that is set to light needs telling
        // here; one that follows the phone goes by the page's own bar, because
        // a scheme that was set can't be let go again.
        .preferredColorScheme(appearance.mode.colorScheme.map { isOverCamera ? .dark : $0 })
        .accessibilityAction(.escape) { onClose?() }
        .onAppear {
            coordinator.haptics.activate(scope: hapticScope)
            attempt.onPaired = { onPaired?() }
            camera = cameraNow
            if showsDesktopCheck { lookNearby() }
        }
        .onDisappear {
            coordinator.haptics.deactivate(scope: hapticScope)
            attempt.leave()
            pendingFocus = nil
            discovery.stop()
            addressInput = ""
            codeInput = ""
            selectedAgentID = nil
        }
    }

    /// A second tap before the page has come in would open it twice, and two
    /// scan pages share one camera.
    private func open(_ route: Route) {
        if path.last != route { path.append(route) }
    }

    private var isOverCamera: Bool {
        camera.notice == nil && (path.last == .scan || (path.isEmpty && !showsDesktopCheck))
    }

    private func closeButton(_ tint: Color) -> some ToolbarContent {
        // One corner on every page, so it never moves under the finger.
        ToolbarItem(placement: .topBarTrailing) {
            if let onClose {
                Button(role: .close, action: onClose)
                    .tint(tint)
            }
        }
    }

    // MARK: - Do you have Aiden?

    private static let faces = [
        AidenBotAvatarRecipe(shape: .orb, color: .sky),
        AidenBotAvatarRecipe(shape: .drop, color: .coral),
        AidenBotAvatarRecipe(shape: .hex, color: .sun),
    ]

    private var desktopCheckPage: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: AidenSpacing.xxl) {
                if verticalSizeClass != .compact {
                    HStack(spacing: AidenSpacing.xl) {
                        ForEach(Self.faces, id: \.color) { face in
                            AidenBotSemanticAvatarView(avatar: .recipe(face), name: "", size: 56)
                        }
                    }
                }
                VStack(alignment: .leading, spacing: AidenSpacing.m) {
                    Text("Do you have Aiden on your computer?")
                        .aidenType(.pageTitle)
                        .foregroundStyle(palette.foreground)
                        .accessibilityAddTraits(.isHeader)
                    Text("This app connects straight to Aiden on your Mac, Linux computer or server.")
                        .aidenType(.rowTitle)
                        .foregroundStyle(palette.secondary)
                }
                .fixedSize(horizontal: false, vertical: true)
                if dynamicTypeSize.isAccessibilitySize { nearbyNote }
            }
            .aidenAnimation(.fade, value: nearbyLine)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, AidenSpacing.xl)
            .padding(.vertical, AidenSpacing.l)
            .frame(maxWidth: AidenSettingsTokens.readableWidth)
            .frame(maxWidth: .infinity)
        }
        .defaultScrollAnchor(.center, for: .alignment)
        .scrollBounceBehavior(.basedOnSize)
        .background(AidenSettingsTokens.pageBackground(palette).ignoresSafeArea())
        .aidenBottomActionBar {
            VStack(alignment: .leading, spacing: AidenSpacing.m) {
                // Large text leaves the bar to its buttons.
                if !dynamicTypeSize.isAccessibilitySize { nearbyNote.padding(.horizontal, AidenSpacing.xs) }
                Button("Yes, it's installed") { open(.scan) }
                    .buttonStyle(AidenCapsuleButtonStyle(kind: .primary, fullWidth: true))
                Button("Not yet, get Aiden") { open(.getDesktop) }
                    .buttonStyle(AidenCapsuleButtonStyle(kind: .soft, fullWidth: true))
            }
            .aidenAnimation(.fade, value: nearbyLine)
        }
        .navigationTitle("Connect a computer")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            // The page says it in its own heading.
            ToolbarItem(placement: .principal) { Color.clear.accessibilityHidden(true) }
            closeButton(palette.foreground)
        }
    }

    @ViewBuilder private var nearbyNote: some View {
        if let nearbyLine {
            Text(nearbyLine)
                .aidenType(.control)
                .foregroundStyle(palette.secondary)
                .fixedSize(horizontal: false, vertical: true)
                .transition(.aidenArrive(reduceMotion: reduceMotion))
        }
    }

    private var nearbyLine: String? {
        guard let first = nearby.first else { return nil }
        return nearby.count == 1
            ? String(localized: "\(first.name) is already running on this Wi-Fi.")
            : String(localized: "\(nearby.count) computers are already running on this Wi-Fi.")
    }

    // MARK: - Get Aiden

    private var getDesktopPage: some View {
        AidenLargeTitlePage("Get Aiden") {
            Text("Install Aiden on the computer you want to connect. Share a link to open it there.")
                .aidenType(.rowTitle)
                .foregroundStyle(palette.secondary)
                .fixedSize(horizontal: false, vertical: true)
                .padding(.horizontal, AidenSettingsTokens.captionHPadding)

            VStack(alignment: .leading, spacing: AidenSpacing.m) {
                AidenGroupedCard {
                    downloadRow("Mac", detail: "chatwithaiden.com", url: AidenDesktopDownloadLinks.macURL)
                    downloadRow("Linux", detail: "github.com/sambitcreate/aiden-agent", url: AidenDesktopDownloadLinks.linuxURL)
                    downloadRow("Server", detail: "aiden serve, from GitHub", url: AidenDesktopDownloadLinks.serverURL)
                }
                Text("Once it's installed, open Settings, then Connections, in Aiden on that computer, or run `aiden serve`.")
                    .aidenType(.control)
                    .foregroundStyle(palette.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.horizontal, AidenSettingsTokens.captionHPadding)
            }
        }
        .aidenBottomActionBar {
            Button("I have Aiden, continue") { open(.scan) }
                .buttonStyle(AidenCapsuleButtonStyle(kind: .primary, fullWidth: true))
        }
        .toolbar { closeButton(palette.foreground) }
    }

    private func downloadRow(_ title: String, detail: String, url: URL) -> some View {
        ShareLink(item: url) {
            HStack(spacing: AidenSpacing.m) {
                VStack(alignment: .leading, spacing: 2) {
                    Text(title)
                        .aidenType(.rowTitle)
                        .foregroundStyle(palette.foreground)
                    Text(detail)
                        .aidenType(.footnote)
                        .foregroundStyle(palette.secondary)
                }
                .multilineTextAlignment(.leading)
                Spacer(minLength: AidenSpacing.s)
                Image(systemName: "square.and.arrow.up")
                    .aidenType(.rowTitle)
                    .foregroundStyle(palette.secondary)
                    .accessibilityHidden(true)
            }
            .padding(.horizontal, AidenSettingsTokens.rowHPadding)
            .padding(.vertical, AidenSpacing.m)
            .contentShape(Rectangle())
        }
        .buttonStyle(AidenSettingsRowButtonStyle())
        .contextMenu {
            Button("Open in Safari", systemImage: "safari") { openURL(url) }
        }
        .accessibilityLabel("\(title), \(detail)")
        .accessibilityHint("Shares the link")
        .accessibilityAction(named: "Open in Safari") { openURL(url) }
    }

    // MARK: - Scan

    private var phase: AidenScanPhase {
        .resolve(attempt: attempt.state, camera: camera, notice: scan.notice, name: connectingName)
    }

    private var connectingName: String {
        guard let payload = scan.payload else { return "" }
        return AidenScannedCode.connectingName(
            for: payload,
            paired: coordinator.installationStore.installations,
            nearby: nearby
        )
    }

    /// The camera, or the page to type on where there is none to use.
    @ViewBuilder private var scanPage: some View {
        if let notice = camera.notice {
            manualPage(notice)
        } else {
            let phase = phase
            AidenScanScreen(
                phase: phase,
                quad: scan.quad,
                isShowingPicture: isShowingPicture,
                nearby: nearby,
                onFrame: { frameCenter = $0 },
                onUse: { agent in
                    open(.manual)
                    use(agent)
                },
                onManualEntry: {
                    open(.manual)
                    if nearby.count < 2 { focusField(.address) }
                },
                onRetry: {
                    attempt.retry()
                    if attempt.isConnectingScan { scan.hold() }
                },
                onStop: { attempt.stop() }
            ) {
                if isScanShowing, camera != .asking {
                    cameraFeed(isHeld: phase.holdsCode)
                }
            }
            .aidenDarkSurface()
            .navigationTitle("Scan")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                // The line by the frame says what to do.
                ToolbarItem(placement: .principal) { Color.clear.accessibilityHidden(true) }
                closeButton(appearance.palette(for: .dark).foreground)
            }
            .toolbarBackground(.hidden, for: .navigationBar)
            .toolbarColorScheme(.dark, for: .navigationBar)
            .onAppear {
                camera = cameraNow
                isScanShowing = true
            }
            .onDisappear { isScanShowing = false }
            .task { await askForCamera() }
            .task(id: scan.notice) {
                // What it is about may have left the picture, which says nothing.
                while scan.notice != nil, !Task.isCancelled {
                    try? await Task.sleep(for: .milliseconds(500))
                    scan.settle()
                }
            }
            .onChange(of: attempt.isConnectingScan) { _, isConnecting in
                if !isConnecting { scan.lookAgain() }
            }
        }
    }

    private var isShowingPicture: Bool {
        switch camera {
        case .scanning: isScanShowing
        case .asking, .starting, .paused, .denied, .restricted, .unavailable, .failed: false
        }
    }

    @ViewBuilder private func cameraFeed(isHeld: Bool) -> some View {
        #if DEBUG
        if let demo {
            AidenDemoPairingFeed(demo: demo, isHeld: isHeld, onSightings: read, onCamera: { camera = $0 })
        } else {
            AidenPairingCameraView(isHeld: isHeld, onSightings: read, onCamera: { camera = $0 })
        }
        #else
        AidenPairingCameraView(isHeld: isHeld, onSightings: read, onCamera: { camera = $0 })
        #endif
    }

    private func read(_ sightings: [AidenScanSighting]) {
        guard !attempt.isBusy, let code = scan.saw(sightings, near: frameCenter) else { return }
        attempt.scanned(code)
    }

    /// Where the camera stands before anything is asked. A device without one,
    /// such as the Simulator, is told so with no permission prompt.
    private var cameraNow: AidenPairingCamera {
        #if DEBUG
        if let demo { return demo.camera }
        #endif
        guard AVCaptureDevice.default(for: .video) != nil else { return .unavailable }
        return switch AVCaptureDevice.authorizationStatus(for: .video) {
        case .authorized: .starting
        case .notDetermined: .asking
        case .restricted: .restricted
        default: .denied
        }
    }

    private func askForCamera() async {
        if camera == .asking {
            let isAllowed = await AVCaptureDevice.requestAccess(for: .video)
            // The page may have closed while the prompt was up.
            guard !Task.isCancelled, camera == .asking else { return }
            camera = isAllowed ? .starting : .denied
        }
        // After the camera's own question, so two never stand on each other.
        lookNearby()
    }

    // MARK: - Nearby

    private var nearby: [AidenDiscoveredAgent] {
        #if DEBUG
        if let demo { return demo.nearby }
        #endif
        return discovery.agents
    }

    private func lookNearby() {
        #if DEBUG
        if demo != nil { return }
        #endif
        discovery.start()
    }

    // MARK: - Address and code

    /// The fields, with why there is no camera when that is how the person got here.
    private func manualPage(_ notice: AidenPairingCameraNotice?) -> some View {
        AidenLargeTitlePage("Address and code") {
            if let notice {
                VStack(alignment: .leading, spacing: AidenSpacing.m) {
                    Text(notice.text)
                        .aidenType(.control)
                        .foregroundStyle(palette.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                    if notice.offersSettings {
                        Button("Open Settings") {
                            if let url = URL(string: UIApplication.openSettingsURLString) { openURL(url) }
                        }
                        .buttonStyle(AidenCapsuleButtonStyle(kind: .soft))
                    }
                }
                .padding(.horizontal, AidenSettingsTokens.captionHPadding)
            }

            VStack(alignment: .leading, spacing: AidenSpacing.l) {
                addressField
                codeField
                Group {
                    if let failure = attempt.typedFailure {
                        Text(failure)
                            .foregroundStyle(palette.dangerText)
                    } else {
                        Text("Both are in Settings, then Connections, in Aiden on your computer, or printed by `aiden serve`. Your provider keys stay on your computer.")
                            .foregroundStyle(palette.secondary)
                    }
                }
                .aidenType(.control)
                .fixedSize(horizontal: false, vertical: true)
                .padding(.horizontal, AidenSettingsTokens.captionHPadding)
                .transition(.opacity)
            }
            .aidenAnimation(.change, value: attempt.typedFailure)
            .aidenAnimation(.change, value: attempt.inputError)

            if !nearby.isEmpty {
                AidenSettingsSection("On this Wi-Fi") {
                    ForEach(nearby) { agent in
                        AidenNearbyComputerRow(agent: agent, isSelected: selectedAgentID == agent.id) { use(agent) }
                    }
                }
            }
        }
        .scrollDismissesKeyboard(.interactively)
        .aidenBottomActionBar {
            Button(action: submitManual) {
                Text(attempt.isConnectingTyped ? "Connecting…" : "Connect")
                    .contentTransition(.opacity)
            }
            .buttonStyle(AidenCapsuleButtonStyle(kind: .primary, fullWidth: true))
            .disabled(attempt.isBusy || (addressInput.isEmpty && codeInput.isEmpty))
        }
        .toolbar { closeButton(palette.foreground) }
        .task(id: pendingFocus) {
            // The page may still be sliding in; focus once it is laid out.
            guard let field = pendingFocus else { return }
            await Task.yield()
            guard !Task.isCancelled else { return }
            focusedField = field
            pendingFocus = nil
        }
        .onAppear {
            guard notice != nil else { return }
            lookNearby()
            // The line above the fields is the news here, so VoiceOver keeps it.
            if nearby.isEmpty, !voiceOverIsOn { focusField(.address) }
        }
        .onDisappear {
            if attempt.isConnectingTyped { attempt.stop() }
        }
        .onChange(of: attempt.typedFailure) { _, failure in
            guard let failure else { return }
            AccessibilityNotification.Announcement(failure).post()
            focusField(.code)
        }
        .onChange(of: nearby) { _, agents in
            guard let selectedAgentID else { return }
            if agents.first(where: { $0.id == selectedAgentID })?.endpoint != addressInput { self.selectedAgentID = nil }
        }
    }

    private var addressField: some View {
        entryField(
            "Computer address",
            prompt: "mac.local or host.ts.net",
            text: $addressInput,
            error: attempt.inputError.flatMap { $0.isAddressError ? $0 : nil }
        )
        .textInputAutocapitalization(.never)
        .keyboardType(.URL)
        .textContentType(.URL)
        .submitLabel(.next)
        .focused($focusedField, equals: .address)
        .onSubmit { focusedField = .code }
        .onChange(of: addressInput) { _, value in
            attempt.edited(address: true)
            if let selectedAgentID, nearby.first(where: { $0.id == selectedAgentID })?.endpoint != value {
                self.selectedAgentID = nil
            }
        }
    }

    private var codeField: some View {
        entryField(
            "Setup code",
            spoken: "Setup code or pairing payload",
            prompt: "20 characters",
            text: $codeInput,
            error: attempt.inputError.flatMap { $0.isAddressError ? nil : $0 }
        )
        .textInputAutocapitalization(.characters)
        .keyboardType(.asciiCapable)
        .submitLabel(.go)
        .focused($focusedField, equals: .code)
        .onSubmit(submitManual)
        .onChange(of: codeInput) { _, value in
            attempt.edited(address: false)
            let formatted = AidenPairingInputParser.formattedManualCodeInput(value)
            if formatted != value { codeInput = formatted }
        }
    }

    private func entryField(
        _ title: LocalizedStringKey,
        spoken: LocalizedStringKey? = nil,
        prompt: LocalizedStringKey,
        text: Binding<String>,
        error: AidenPairingInputError?
    ) -> some View {
        AidenSettingsSection(title) {
            VStack(alignment: .leading, spacing: 0) {
                TextField(title, text: text, prompt: Text(prompt).foregroundStyle(palette.secondary))
                    .aidenType(.rowTitle)
                    .foregroundStyle(palette.foreground)
                    .autocorrectionDisabled()
                    .accessibilityLabel(spoken ?? title)
                    .padding(.horizontal, AidenSettingsTokens.rowHPadding)
                    .frame(minHeight: AidenSettingsTokens.rowMinHeight)
                if let error {
                    Text(error.message)
                        .aidenType(.footnote)
                        .foregroundStyle(palette.dangerText)
                        .fixedSize(horizontal: false, vertical: true)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(.horizontal, AidenSettingsTokens.rowHPadding)
                        .padding(.bottom, AidenSpacing.m)
                        .transition(.opacity)
                }
            }
        }
    }

    // MARK: - Actions

    /// A nearby computer's Use: its address goes in the field and the code
    /// field takes the keyboard.
    private func use(_ agent: AidenDiscoveredAgent) {
        guard let endpoint = agent.endpoint else { return }
        selectedAgentID = agent.id
        addressInput = endpoint
        focusField(.code)
    }

    /// Focuses a field that may only now be coming on screen, once it is there.
    /// The page's `.task(id: pendingFocus)` does the focusing, so it is
    /// dropped if the page goes away first.
    private func focusField(_ field: Field) {
        pendingFocus = field
    }

    private func submitManual() {
        guard !attempt.isBusy else { return }
        if let error = attempt.submit(address: addressInput, code: codeInput) {
            focusedField = error.isAddressError ? .address : .code
            AccessibilityNotification.Announcement(error.message).post()
        } else {
            focusedField = nil
        }
    }
}
