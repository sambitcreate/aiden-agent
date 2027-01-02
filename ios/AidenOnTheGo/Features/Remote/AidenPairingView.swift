import AVFoundation
import SwiftUI
import UIKit

struct AidenDiscoveredAgent: Identifiable, Equatable {
    let id: String
    let name: String
    let endpoint: String?
}

enum AidenPairingAlertCopy {
    static let title = String(localized: "Aiden On The Go")
    static let fallbackMessage = String(localized: "Try again from Aiden Agent → Settings → Connections.")
}

enum AidenDesktopDownloadLinks {
    static let macURL = URL(string: "https://chatwithaiden.com/")!
    static let linuxURL = URL(string: "https://github.com/sambitcreate/aiden-agent")!
    static let serverURL = URL(string: "https://github.com/sambitcreate/aiden-agent")!
}

enum AidenPairingSubmission: Equatable {
    case payload(String)
    case manual(endpoint: URL, code: String)
}

enum AidenPairingInputError: Error, Equatable {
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
        guard
            trimmed.hasPrefix("{")
                || trimmed.hasPrefix("aiden-otg:")
                || trimmed.hasPrefix("aiden-pair:")
        else {
            return nil
        }
        guard let data = trimmed.data(using: .utf8),
            (try? AidenRemoteJSONDecoder.decodePairingPayload(from: data)) != nil
        else {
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
        let characters =
            value
            .uppercased()
            .filter { $0 != "-" && $0 != " " }
            .prefix(20)
        guard characters.allSatisfy(allowedCodeScalars.contains) else { return value }
        return stride(from: 0, to: characters.count, by: 4).map { start in
            let lower = characters.index(characters.startIndex, offsetBy: start)
            let upper =
                characters.index(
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
            })
        else { return nil }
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
                service.port > 0
            {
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
                String(
                    localized:
                        "Connect a Mac, Linux desktop, or server running Aiden to access your workspaces and Bots.")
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
                .background(
                    palette.sidebar, in: RoundedRectangle(cornerRadius: AidenRadius.control, style: .continuous)
                )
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

struct AidenPairingView: View {
    private enum Route: Hashable {
        case getDesktop
        case addComputer
    }

    private enum Field: Hashable {
        case address
        case code
    }

    @Bindable var coordinator: AidenRemoteCoordinator
    let showsDesktopCheck: Bool
    var onClose: (() -> Void)?
    var onPaired: (() -> Void)?

    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenCodeTypography) private var codeTypography
    @Environment(\.openURL) private var openURL
    @Environment(\.aidenReduceMotion) private var reduceMotion

    @StateObject private var discovery = AidenDiscoveryModel()
    @State private var path: [Route] = []
    @State private var addressInput = ""
    @State private var codeInput = ""
    @State private var selectedAgentID: String?
    @State private var inlineError: String?
    @State private var inputError: AidenPairingInputError?
    @State private var camera: AidenPairingCamera = .starting
    @State private var scanComplete = false
    /// The last QR whose pairing failed. The camera passes over it while it
    /// stays in frame, so a bad or used code is not retried on every frame;
    /// a different code is read as usual.
    @State private var failedQRPayload: String?
    /// A field to focus once it is on screen; see `focusField(_:)`.
    @State private var pendingFocus: Field?
    /// The person pressed "Enter address and code".
    @State private var openedManualEntry = false
    @State private var pairingTask: Task<Void, Never>?
    @State private var hapticScope = UUID()
    @FocusState private var focusedField: Field?

    init(
        coordinator: AidenRemoteCoordinator,
        showsDesktopCheck: Bool = false,
        onClose: (() -> Void)? = nil,
        onPaired: (() -> Void)? = nil
    ) {
        self.coordinator = coordinator
        self.showsDesktopCheck = showsDesktopCheck
        self.onClose = onClose
        self.onPaired = onPaired
    }

    var body: some View {
        NavigationStack(path: $path) {
            Group {
                if showsDesktopCheck {
                    desktopCheckPage
                } else {
                    addComputerPage(isRoot: true)
                }
            }
            .navigationDestination(for: Route.self) { route in
                switch route {
                case .getDesktop:
                    getDesktopPage
                case .addComputer:
                    addComputerPage(isRoot: false)
                }
            }
        }
        .background(palette.canvas.ignoresSafeArea())
        .onAppear {
            coordinator.haptics.activate(scope: hapticScope)
            discovery.start()
        }
        .onDisappear {
            coordinator.haptics.deactivate(scope: hapticScope)
            pairingTask?.cancel()
            pairingTask = nil
            camera = .starting
            scanComplete = false
            failedQRPayload = nil
            pendingFocus = nil
            openedManualEntry = false
            discovery.stop()
            addressInput = ""
            codeInput = ""
            selectedAgentID = nil
            inlineError = nil
            inputError = nil
        }
    }

    // MARK: - Step 1: Desktop Check

    private var desktopCheckPage: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: AidenSpacing.xl) {
                VStack(alignment: .leading, spacing: AidenSpacing.s) {
                    Text("Do you have Aiden on your computer?")
                        .font(.title2.bold())
                        .foregroundStyle(palette.foreground)
                    Text("Aiden On The Go connects directly to Aiden Agent on your Mac, Linux computer, or server.")
                        .font(.subheadline)
                        .foregroundStyle(palette.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
                .padding(.horizontal, AidenSpacing.xs)

                VStack(spacing: 0) {
                    NavigationLink(value: Route.addComputer) {
                        desktopCheckRow(
                            title: String(localized: "Yes, it’s installed"),
                            subtitle: String(localized: "Scan a QR code or enter a setup code"),
                            systemImage: "checkmark.circle",
                            iconForeground: palette.accent,
                            iconBackground: palette.accent.opacity(0.12)
                        )
                    }
                    .buttonStyle(.plain)

                    Divider().padding(.leading, 64)

                    NavigationLink(value: Route.getDesktop) {
                        desktopCheckRow(
                            title: String(localized: "Not yet — get Aiden"),
                            subtitle: String(localized: "Download for Mac, Linux, or server"),
                            systemImage: "arrow.down.circle",
                            iconForeground: palette.foreground,
                            iconBackground: palette.sidebar
                        )
                    }
                    .buttonStyle(.plain)
                }
                .background(palette.raised, in: RoundedRectangle(cornerRadius: AidenRadius.card, style: .continuous))

                if let firstAgent = discovery.agents.first {
                    HStack(spacing: AidenSpacing.s) {
                        Circle()
                            .fill(palette.success)
                            .frame(width: 8, height: 8)
                            .accessibilityHidden(true)
                        Text(
                            discovery.agents.count == 1
                                ? String(localized: "\(firstAgent.name) is already running on this Wi-Fi.")
                                : String(
                                    localized: "\(discovery.agents.count) computers are already running on this Wi-Fi.")
                        )
                        .font(.footnote)
                        .foregroundStyle(palette.secondary)
                    }
                    .padding(.horizontal, AidenSpacing.xs)
                }
            }
            .frame(maxWidth: 560, alignment: .leading)
            .frame(maxWidth: .infinity)
            .padding(.horizontal, AidenSpacing.l)
            .padding(.top, AidenSpacing.xl)
            .padding(.bottom, AidenSpacing.xxl)
        }
        .background(palette.canvas.ignoresSafeArea())
        .navigationTitle("Connect Aiden")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            if let onClose {
                ToolbarItem(placement: .cancellationAction) {
                    Button {
                        onClose()
                    } label: {
                        Image(systemName: "xmark")
                    }
                    .accessibilityLabel("Close")
                }
            }
        }
    }

    private func desktopCheckRow(
        title: String,
        subtitle: String,
        systemImage: String,
        iconForeground: Color,
        iconBackground: Color
    ) -> some View {
        HStack(spacing: AidenSpacing.m) {
            Image(systemName: systemImage)
                .font(.system(size: 18, weight: .semibold))
                .foregroundStyle(iconForeground)
                .frame(width: 36, height: 36)
                .background(iconBackground, in: RoundedRectangle(cornerRadius: 11, style: .continuous))
                .accessibilityHidden(true)

            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                    .font(.body.weight(.semibold))
                    .foregroundStyle(palette.foreground)
                Text(subtitle)
                    .font(.footnote)
                    .foregroundStyle(palette.secondary)
            }

            Spacer(minLength: AidenSpacing.s)

            Image(systemName: "chevron.right")
                .font(.footnote.weight(.semibold))
                .foregroundStyle(palette.secondary.opacity(0.65))
                .accessibilityHidden(true)
        }
        .padding(.horizontal, AidenSpacing.l)
        .padding(.vertical, 14)
        .contentShape(Rectangle())
    }

    // MARK: - Step 2: Get Aiden (Desktop / Server Links)

    private var getDesktopPage: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: AidenSpacing.l) {
                Text(
                    "Install Aiden on the computer you want to connect. Share a link to open it on your Mac or Linux machine."
                )
                .font(.subheadline)
                .foregroundStyle(palette.secondary)
                .fixedSize(horizontal: false, vertical: true)
                .padding(.horizontal, AidenSpacing.xs)

                VStack(spacing: 0) {
                    downloadRow(
                        title: String(localized: "Mac"),
                        subtitle: "chatwithaiden.com",
                        systemImage: "laptopcomputer",
                        url: AidenDesktopDownloadLinks.macURL,
                        accentIcon: true
                    )
                    Divider().padding(.leading, 62)
                    downloadRow(
                        title: String(localized: "Linux"),
                        subtitle: "github.com/sambitcreate/aiden-agent",
                        systemImage: "terminal",
                        url: AidenDesktopDownloadLinks.linuxURL,
                        accentIcon: false
                    )
                    Divider().padding(.leading, 62)
                    downloadRow(
                        title: String(localized: "Server"),
                        subtitle: "aiden serve · GitHub",
                        systemImage: "server.rack",
                        url: AidenDesktopDownloadLinks.serverURL,
                        accentIcon: false
                    )
                }
                .background(palette.raised, in: RoundedRectangle(cornerRadius: AidenRadius.card, style: .continuous))

                Text("Once installed, open Settings → Connections in Aiden Agent or run `aiden serve`.")
                    .font(.footnote)
                    .foregroundStyle(palette.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.horizontal, AidenSpacing.xs)
            }
            .frame(maxWidth: 560, alignment: .leading)
            .frame(maxWidth: .infinity)
            .padding(.horizontal, AidenSpacing.l)
            .padding(.top, AidenSpacing.l)
            .padding(.bottom, AidenSpacing.xxl)
        }
        .background(palette.canvas.ignoresSafeArea())
        .safeAreaInset(edge: .bottom, spacing: 0) {
            Button {
                path.append(.addComputer)
            } label: {
                Text("I Have Aiden — Continue")
                    .font(.headline)
                    .frame(maxWidth: .infinity)
                    .foregroundStyle(palette.onFillAccent)
            }
            .controlSize(.large)
            .aidenSolidFillTint()
            .buttonStyle(.glassProminent)
            .frame(maxWidth: 420)
            .padding(.horizontal, AidenSpacing.xl)
            .padding(.top, AidenSpacing.s)
            .padding(.bottom, AidenSpacing.m)
        }
        .navigationTitle("Get Aiden")
        .navigationBarTitleDisplayMode(.inline)
    }

    private func downloadRow(
        title: String,
        subtitle: String,
        systemImage: String,
        url: URL,
        accentIcon: Bool
    ) -> some View {
        HStack(spacing: AidenSpacing.m) {
            Button {
                openURL(url)
            } label: {
                HStack(spacing: AidenSpacing.m) {
                    Image(systemName: systemImage)
                        .font(.system(size: 16, weight: .semibold))
                        .foregroundStyle(accentIcon ? palette.accent : palette.foreground)
                        .frame(width: 36, height: 36)
                        .background(
                            accentIcon ? palette.accent.opacity(0.12) : palette.sidebar,
                            in: RoundedRectangle(cornerRadius: 10, style: .continuous)
                        )
                        .accessibilityHidden(true)

                    VStack(alignment: .leading, spacing: 2) {
                        Text(title)
                            .font(.body.weight(.semibold))
                            .foregroundStyle(palette.foreground)
                        Text(subtitle)
                            .font(.footnote)
                            .foregroundStyle(palette.secondary)
                            .lineLimit(1)
                            .truncationMode(.middle)
                    }

                    Spacer(minLength: AidenSpacing.s)

                    Image(systemName: "arrow.up.right")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(accentIcon ? palette.accent : palette.secondary)
                        .accessibilityHidden(true)
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel("\(title), \(subtitle)")
            .accessibilityHint("Opens download link in Safari.")

            ShareLink(item: url) {
                Image(systemName: "square.and.arrow.up")
                    .font(.system(size: 14, weight: .semibold))
                    .foregroundStyle(palette.foreground)
                    .frame(width: 32, height: 32)
                    .background(palette.sidebar, in: Circle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel("Share \(title) link")
        }
        .padding(.horizontal, AidenSpacing.l)
        .padding(.vertical, 13)
    }

    // MARK: - Step 3: Add Computer (Inline Frosted QR + Nearby + Manual)

    private var addComputerLayout: AidenAddComputerLayout {
        .resolve(
            camera: camera,
            isPairing: coordinator.isMutating || pairingTask != nil,
            openedManualEntry: openedManualEntry,
            pickedNearby: selectedAgentID != nil,
            hasTypedEntry: !addressInput.isEmpty || !codeInput.isEmpty,
            hasEntryError: inputError != nil,
            pairingFailed: inlineError != nil
        )
    }

    /// The address and code section, which the page scrolls to while typing.
    private static let manualEntryAnchor = "pairing-manual-entry"

    /// Add Computer: the camera first, then computers on this Wi-Fi, then
    /// the address and code, folded behind one button until asked for.
    private func addComputerPage(isRoot: Bool) -> some View {
        let layout = addComputerLayout
        return ScrollViewReader { proxy in
            AidenLargeTitlePage("Add Computer") {
                viewfinderSection(layout)

                if !discovery.agents.isEmpty {
                    AidenSettingsSection("Nearby on Wi-Fi") {
                        ForEach(discovery.agents) { agent in
                            AidenNearbyComputerRow(agent: agent, isSelected: selectedAgentID == agent.id) {
                                use(agent)
                            }
                        }
                    }
                }

                if layout.showsManualEntry {
                    manualEntrySection
                        .id(Self.manualEntryAnchor)
                        .transition(.opacity.combined(with: .move(edge: .bottom)))
                }
            }
            .task(id: pendingFocus) {
                // The field may only now be unfolding; focus it once it is laid out.
                guard let field = pendingFocus else { return }
                await Task.yield()
                guard !Task.isCancelled else { return }
                focusedField = field
                pendingFocus = nil
            }
            .task(id: focusedField) {
                // Typing brings up the keyboard over the lower half of the page;
                // once it is up, lift both fields and their footer above it so
                // the second field can be reached without scrolling by hand.
                guard focusedField != nil else { return }
                try? await Task.sleep(for: .milliseconds(350))
                guard !Task.isCancelled, focusedField != nil else { return }
                withAnimation(reduceMotion ? nil : .snappy(duration: 0.25)) {
                    proxy.scrollTo(Self.manualEntryAnchor, anchor: .bottom)
                }
            }
        }
        .animation(reduceMotion ? nil : .snappy(duration: 0.25), value: layout.showsManualEntry)
        .scrollDismissesKeyboard(.interactively)
        .aidenBottomActionBar {
            if layout.showsManualEntry {
                Button {
                    submitManual()
                } label: {
                    Text(coordinator.isMutating ? "Connecting…" : "Connect")
                }
                .buttonStyle(AidenCapsuleButtonStyle(kind: .primary, fullWidth: true))
                .disabled(coordinator.isMutating || (addressInput.isEmpty && codeInput.isEmpty))
            } else {
                Button {
                    openedManualEntry = true
                    focusField(.address)
                } label: {
                    Text("Enter address and code")
                        .aidenType(.rowTitle)
                        .fontWeight(.medium)
                        .foregroundStyle(palette.foreground)
                        .frame(maxWidth: .infinity, minHeight: AidenSettingsTokens.minimumHitSize)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.borderless)
            }
        }
        .toolbar {
            if isRoot, let onClose {
                ToolbarItem(placement: .cancellationAction) {
                    Button {
                        onClose()
                    } label: {
                        Image(systemName: "xmark")
                    }
                    .accessibilityLabel("Close")
                }
            }
        }
        .task { await startCamera() }
        .onChange(of: discovery.agents) { _, agents in
            guard let selectedAgentID else { return }
            guard let selected = agents.first(where: { $0.id == selectedAgentID }),
                selected.endpoint == addressInput
            else {
                self.selectedAgentID = nil
                return
            }
        }
        .onDisappear {
            // Coming back asks the camera again, so a turned-on permission shows.
            camera = .starting
        }
    }

    /// The square viewfinder over the live camera, and the line under it.
    private func viewfinderSection(_ layout: AidenAddComputerLayout) -> some View {
        VStack(spacing: AidenSpacing.l) {
            AidenScanViewfinder(
                isScanning: layout.viewfinderScans,
                didRecognize: scanComplete,
                accessibilityText: Text(viewfinderAccessibilityLabel(layout.caption))
            ) {
                ZStack {
                    AidenScanViewfinderPlaceholder()
                    if layout.viewfinderScans, !scanComplete {
                        AidenInlineQRScannerView(
                            ignoredPayload: failedQRPayload,
                            onCode: { payload in handleScannedQRPayload(payload) },
                            onUnavailable: { camera = .unavailable }
                        )
                    }
                    if layout.caption == .connecting {
                        ProgressView()
                            .tint(palette.canvas)
                            .controlSize(.large)
                    }
                }
            }
            .frame(maxWidth: 320)
            .accessibilityIdentifier("pairing-viewfinder")

            VStack(spacing: AidenSpacing.s) {
                Text(caption(layout.caption))
                    .aidenType(.footnote)
                    .foregroundStyle(palette.secondary)
                    .multilineTextAlignment(.center)
                    .fixedSize(horizontal: false, vertical: true)
                if layout.offersCameraSettings {
                    Button("Open Settings") {
                        if let url = URL(string: UIApplication.openSettingsURLString) {
                            openURL(url)
                        }
                    }
                    .buttonStyle(AidenCapsuleButtonStyle(kind: .soft))
                }
            }
            .padding(.horizontal, AidenSpacing.l)
        }
        .frame(maxWidth: .infinity)
    }

    private func caption(_ caption: AidenAddComputerLayout.Caption) -> LocalizedStringKey {
        switch caption {
        case .pointAtCode: "Point at the QR on your computer"
        case .connecting: "Connecting…"
        case .cameraOff: "Camera access is off for Aiden. Turn it on in Settings, or enter the address and code."
        case .noCamera: "This device has no camera. Enter the address and code instead."
        }
    }

    /// What VoiceOver reads for the viewfinder, which follows the camera's state.
    private func viewfinderAccessibilityLabel(_ caption: AidenAddComputerLayout.Caption) -> LocalizedStringKey {
        switch caption {
        case .pointAtCode: "Camera viewfinder. Point it at the pairing code on your computer."
        case .connecting: "Camera viewfinder. Connecting."
        case .cameraOff: "Camera access is off. Turn it on in Settings, or enter the address and code instead."
        case .noCamera: "Camera not available. Enter the address and code instead."
        }
    }

    private var manualEntrySection: some View {
        VStack(alignment: .leading, spacing: AidenSpacing.s) {
            AidenSettingsSection("Address and code") {
                VStack(alignment: .leading, spacing: 0) {
                    TextField("mac.local or host.ts.net", text: $addressInput)
                        .font(codeTypography.swiftUIFont(relativeTo: .body))
                        .foregroundStyle(palette.foreground)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .keyboardType(.URL)
                        .textContentType(.URL)
                        .submitLabel(.next)
                        .focused($focusedField, equals: .address)
                        .onSubmit { focusedField = .code }
                        .accessibilityLabel("Computer address")
                        .onChange(of: addressInput) { _, value in
                            inlineError = nil
                            if inputError?.isAddressError == true { inputError = nil }
                            if let selectedAgentID {
                                let selectedEndpoint = discovery.agents.first { $0.id == selectedAgentID }?.endpoint
                                if selectedEndpoint != value { self.selectedAgentID = nil }
                            }
                        }
                        .padding(.horizontal, AidenSettingsTokens.rowHPadding)
                        .frame(minHeight: AidenSettingsTokens.rowMinHeight)
                    if let inputError, inputError.isAddressError {
                        fieldError(inputError)
                    }
                }
                VStack(alignment: .leading, spacing: 0) {
                    TextField("Setup code or payload", text: $codeInput)
                        .font(codeTypography.swiftUIFont(relativeTo: .body))
                        .foregroundStyle(palette.foreground)
                        .textInputAutocapitalization(.characters)
                        .autocorrectionDisabled()
                        .keyboardType(.asciiCapable)
                        .submitLabel(.go)
                        .focused($focusedField, equals: .code)
                        .onSubmit { submitManual() }
                        .accessibilityLabel("Setup code or pairing payload")
                        .onChange(of: codeInput) { _, value in
                            inlineError = nil
                            if inputError?.isAddressError == false { inputError = nil }
                            let formatted = AidenPairingInputParser.formattedManualCodeInput(value)
                            if formatted != value {
                                codeInput = formatted
                            }
                        }
                        .padding(.horizontal, AidenSettingsTokens.rowHPadding)
                        .frame(minHeight: AidenSettingsTokens.rowMinHeight)
                    if let inputError, !inputError.isAddressError {
                        fieldError(inputError)
                    }
                }
            }

            Group {
                if let inlineError {
                    Text(inlineError)
                } else {
                    Text(
                        "From Connections in Aiden on your computer, or `aiden serve`. Your provider keys stay on your computer."
                    )
                }
            }
            .aidenType(.footnote)
            .foregroundStyle(inlineError != nil ? palette.dangerText : palette.secondary)
            .fixedSize(horizontal: false, vertical: true)
            .padding(.horizontal, AidenSettingsTokens.rowHPadding)
        }
    }
    private func fieldError(_ error: AidenPairingInputError) -> some View {
        Text(error.message)
            .aidenType(.footnote)
            .foregroundStyle(palette.dangerText)
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, AidenSettingsTokens.rowHPadding)
            .padding(.bottom, AidenSpacing.s)
    }

    // MARK: - Actions

    /// A nearby computer's Use: its address goes in the field and the code
    /// field takes the keyboard.
    private func use(_ agent: AidenDiscoveredAgent) {
        guard let endpoint = agent.endpoint else { return }
        selectedAgentID = agent.id
        addressInput = endpoint
        inlineError = nil
        focusField(.code)
    }

    /// Focuses a field that may only now be unfolding, once it is on screen.
    /// The page's `.task(id: pendingFocus)` does the focusing, so it is
    /// dropped if the page goes away first.
    private func focusField(_ field: Field) {
        pendingFocus = field
    }

    /// Starts the camera as the page opens. A device with no camera, such as
    /// the Simulator, is told so without a permission prompt.
    private func startCamera() async {
        guard camera == .starting else { return }
        guard AVCaptureDevice.default(for: .video) != nil else {
            camera = .unavailable
            return
        }
        switch AVCaptureDevice.authorizationStatus(for: .video) {
        case .authorized:
            camera = .scanning
        case .notDetermined:
            let granted = await AVCaptureDevice.requestAccess(for: .video)
            // The page may have closed while the prompt was up.
            guard !Task.isCancelled, camera == .starting else { return }
            camera = granted ? .scanning : .denied
        default:
            camera = .denied
        }
    }

    private func handleScannedQRPayload(_ payload: String) {
        guard !scanComplete, payload != failedQRPayload else { return }
        scanComplete = true
        inlineError = nil
        startPairing(qrPayload: payload) {
            await coordinator.pair(qrPayload: payload)
        }
    }

    private func submitManual() {
        guard !coordinator.isMutating, pairingTask == nil else { return }
        inlineError = nil
        let submission = AidenPairingInputParser.submission(address: addressInput, code: codeInput)
        switch submission {
        case .failure(let error):
            inputError = error
            focusedField = error.isAddressError ? .address : .code
            AccessibilityNotification.Announcement(error.message).post()
        case .success(.payload(let payload)):
            inputError = nil
            focusedField = nil
            startPairing {
                await coordinator.pair(qrPayload: payload)
            }
        case .success(.manual(let endpoint, let code)):
            inputError = nil
            focusedField = nil
            startPairing {
                await coordinator.pair(manualCode: code, endpoint: endpoint)
            }
        }
    }

    /// - Parameter qrPayload: the scanned code this attempt pairs with, which
    ///   the camera passes over if the attempt fails.
    private func startPairing(
        qrPayload: String? = nil,
        operation: @escaping @MainActor () async -> AidenPairingAttemptResult
    ) {
        guard pairingTask == nil else { return }
        let attemptID = UUID()
        pairingTask = Task { @MainActor in
            let result = await operation()
            guard !Task.isCancelled else {
                pairingTask = nil
                return
            }
            if result == .succeeded {
                coordinator.haptics.play(
                    .success,
                    scope: hapticScope,
                    dedupeKey: "pair:\(attemptID.uuidString)"
                )
                addressInput = ""
                codeInput = ""
                selectedAgentID = nil
                inlineError = nil
                failedQRPayload = nil
                onPaired?()
            } else if result == .failed {
                coordinator.haptics.play(
                    .error,
                    scope: hapticScope,
                    dedupeKey: "pair:\(attemptID.uuidString)"
                )
                inlineError = coordinator.presentedError ?? AidenPairingAlertCopy.fallbackMessage
                coordinator.presentedError = nil
                if let qrPayload { failedQRPayload = qrPayload }
                scanComplete = false
            }
            pairingTask = nil
        }
    }
}

// MARK: - Inline QR Camera

/// Where the camera accepts a code: the whole square viewfinder, inside its
/// rounded corners, so a code the person can see is a code that is read.
enum AidenPairingScanWindow {
    static let cornerRadius: CGFloat = AidenRadius.card

    static func rect(in bounds: CGRect) -> CGRect {
        let side = min(bounds.width, bounds.height)
        return CGRect(x: bounds.midX - side / 2, y: bounds.midY - side / 2, width: side, height: side)
    }

    static func path(in bounds: CGRect) -> UIBezierPath {
        UIBezierPath(roundedRect: rect(in: bounds), cornerRadius: cornerRadius)
    }

    static func containsCode(center: CGPoint, in bounds: CGRect) -> Bool {
        bounds.contains(center) && path(in: bounds).contains(center)
    }
}

private struct AidenInlineQRScannerView: UIViewRepresentable {
    /// A code the scanner reads past without delivering, such as one whose
    /// pairing just failed and is still in frame.
    var ignoredPayload: String?
    let onCode: (String) -> Void
    let onUnavailable: () -> Void

    func makeCoordinator() -> Coordinator {
        let coordinator = Coordinator(onCode: onCode, onUnavailable: onUnavailable)
        coordinator.ignoredPayload = ignoredPayload
        return coordinator
    }

    func makeUIView(context: Context) -> PreviewUIView {
        let view = PreviewUIView()
        context.coordinator.start(in: view)
        return view
    }

    func updateUIView(_ uiView: PreviewUIView, context: Context) {
        context.coordinator.onCode = onCode
        context.coordinator.onUnavailable = onUnavailable
        context.coordinator.ignoredPayload = ignoredPayload
    }

    static func dismantleUIView(_ uiView: PreviewUIView, coordinator: Coordinator) {
        coordinator.stop()
    }

    final class PreviewUIView: UIView {
        override class var layerClass: AnyClass { AVCaptureVideoPreviewLayer.self }
        var previewLayer: AVCaptureVideoPreviewLayer { layer as! AVCaptureVideoPreviewLayer }
        var onLayout: ((PreviewUIView) -> Void)?

        override func layoutSubviews() {
            super.layoutSubviews()
            onLayout?(self)
        }
    }

    final class Coordinator: NSObject, AVCaptureMetadataOutputObjectsDelegate {
        var onCode: (String) -> Void
        var onUnavailable: () -> Void
        var ignoredPayload: String?
        private let session = AVCaptureSession()
        private let queue = DispatchQueue(label: "aiden.inline-qr-scanner")
        // Capture output is owned by the session queue. Preview geometry lives on the main queue.
        private var scanOutput: AVCaptureMetadataOutput?
        private var sessionStopped = false
        private weak var preview: PreviewUIView?
        private var delivered = false
        private var isDismantled = false

        init(onCode: @escaping (String) -> Void, onUnavailable: @escaping () -> Void) {
            self.onCode = onCode
            self.onUnavailable = onUnavailable
        }

        func start(in view: PreviewUIView) {
            preview = view
            view.previewLayer.session = session
            view.previewLayer.videoGravity = .resizeAspectFill
            view.onLayout = { [weak self] in self?.updateScanRegion(in: $0) }
            queue.async { [weak self] in
                guard let self, !self.sessionStopped else { return }
                guard let output = self.configureSession() else {
                    DispatchQueue.main.async { [weak self] in
                        guard let self, !self.isDismantled else { return }
                        self.onUnavailable()
                    }
                    return
                }
                self.scanOutput = output
                self.session.startRunning()
                DispatchQueue.main.async { [weak self] in
                    guard let self, let preview = self.preview else { return }
                    self.updateScanRegion(in: preview)
                }
            }
        }

        private func updateScanRegion(in view: PreviewUIView) {
            guard !isDismantled, view.previewLayer.connection != nil, !view.bounds.isEmpty else { return }
            let window = AidenPairingScanWindow.rect(in: view.bounds).intersection(view.bounds)
            let region = view.previewLayer.metadataOutputRectConverted(fromLayerRect: window)
            queue.async { [weak self] in
                guard let self, !self.sessionStopped else { return }
                self.scanOutput?.rectOfInterest = region
            }
        }

        func stop() {
            isDismantled = true
            queue.async { [weak self] in
                guard let self else { return }
                self.sessionStopped = true
                if self.session.isRunning {
                    self.session.stopRunning()
                }
            }
        }

        private func configureSession() -> AVCaptureMetadataOutput? {
            guard let camera = AVCaptureDevice.default(for: .video),
                let input = try? AVCaptureDeviceInput(device: camera)
            else {
                return nil
            }
            session.beginConfiguration()
            guard session.canAddInput(input) else {
                session.commitConfiguration()
                return nil
            }
            session.addInput(input)

            let output = AVCaptureMetadataOutput()
            guard session.canAddOutput(output) else {
                session.removeInput(input)
                session.commitConfiguration()
                return nil
            }
            session.addOutput(output)
            session.commitConfiguration()

            guard output.availableMetadataObjectTypes.contains(.qr) else {
                session.beginConfiguration()
                session.removeOutput(output)
                session.removeInput(input)
                session.commitConfiguration()
                return nil
            }
            // Wait for the live preview to supply the region before accepting any QR codes.
            output.rectOfInterest = .zero
            output.setMetadataObjectsDelegate(self, queue: .main)
            output.metadataObjectTypes = [.qr]
            return output
        }

        func metadataOutput(
            _ output: AVCaptureMetadataOutput,
            didOutput metadataObjects: [AVMetadataObject],
            from connection: AVCaptureConnection
        ) {
            guard !delivered, !isDismantled, let preview else { return }
            for case let object as AVMetadataMachineReadableCodeObject in metadataObjects where object.type == .qr {
                // A queued frame can arrive after layout changes. Check against the current cutout.
                guard let value = object.stringValue,
                    value != ignoredPayload,
                    let transformed = preview.previewLayer.transformedMetadataObject(for: object),
                    AidenPairingScanWindow.containsCode(
                        center: CGPoint(x: transformed.bounds.midX, y: transformed.bounds.midY),
                        in: preview.bounds
                    )
                else { continue }
                delivered = true
                stop()
                onCode(value)
                return
            }
        }
    }
}
