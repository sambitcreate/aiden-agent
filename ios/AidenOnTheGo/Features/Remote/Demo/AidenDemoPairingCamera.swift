#if DEBUG
import CoreImage.CIFilterBuiltins
import SwiftUI

/// A pretend camera for the scan screen, only with `-AidenDemoPairingCamera
/// <scene>`, because the Simulator has none. The code it shows is made here and
/// pairs with nothing: no request leaves the app and nothing is saved. The
/// computers nearby are made up too, so no real name lands in a screenshot.
/// `-AidenDemoPairingMany` finds three of them.
struct AidenDemoPairingCamera: Equatable {
    enum Scene: String, CaseIterable {
        /// Nothing in view.
        case look
        /// Reads a code and pairs, or fails to.
        case read, fail
        /// Reads a code that can't be used.
        case other, expired
        /// The camera itself is away.
        case busy, denied, restricted, none
    }

    static let launchArgument = "-AidenDemoPairingCamera"

    let scene: Scene
    var hasMany = false

    static func requested(in arguments: [String] = ProcessInfo.processInfo.arguments) -> Self? {
        guard let flag = arguments.firstIndex(of: launchArgument) else { return nil }
        guard arguments.indices.contains(flag + 1), let scene = Scene(rawValue: arguments[flag + 1]) else {
            preconditionFailure("\(launchArgument) needs one of: \(Scene.allCases.map(\.rawValue).joined(separator: ", "))")
        }
        return Self(scene: scene, hasMany: arguments.contains("-AidenDemoPairingMany"))
    }

    var camera: AidenPairingCamera {
        switch scene {
        case .look, .read, .fail, .other, .expired, .busy: .starting
        case .denied: .denied
        case .restricted: .restricted
        case .none: .unavailable
        }
    }

    var nearby: [AidenDiscoveredAgent] {
        ["Studio Mac", "Laptop", "Build Server"].prefix(hasMany ? 3 : 1).map { name in
            let id = name.split(separator: " ")[0].lowercased()
            return AidenDiscoveredAgent(id: id, name: name, endpoint: "https://\(id).demo.invalid\(AidenRemoteProtocol.basePath)")
        }
    }

    /// The code in the picture, or nil when there is none to read.
    func code(now: Date = .now) -> String? {
        switch scene {
        case .look, .busy, .denied, .restricted, .none: return nil
        case .other: return "https://chatwithaiden.com/"
        case .read, .fail, .expired: break
        }
        let expiry = ISO8601DateFormatter().string(from: now.addingTimeInterval(scene == .expired ? -60 : 240))
        let blank = String(repeating: "A", count: 43)
        return """
        {"kind":"aiden-pairing-v1","bootstrap":{"protocolVersion":1,"instanceId":"studio",\
        "endpoint":"https://studio.demo.invalid\(AidenRemoteProtocol.basePath)","serverSpkiSha256":"sha256/\(blank)=",\
        "secret":"\(blank)","expiresAt":"\(expiry)"},"trust":{"mode":"system"}}
        """
    }

    @MainActor
    func attempts(coordinator: AidenRemoteCoordinator, hapticScope: UUID) -> AidenPairingAttemptModel {
        var tries = 0
        var reason: String?
        return AidenPairingAttemptModel(
            // Long enough for XCUITest's 1 s predicate poll to catch Connected reliably.
            pace: .init(connected: .milliseconds(1_600)),
            pair: { [scene] _ in
                tries += 1
                // A second try lasts, so there is time to take it back.
                do { try await Task.sleep(for: .milliseconds(tries == 1 ? 1_600 : 8_000)) } catch { return .cancelled }
                guard scene == .fail else { return .succeeded }
                reason = String(localized: "It isn't answering. Check that it's awake and on the same network.")
                return .failed
            },
            takeReason: {
                defer { reason = nil }
                return reason
            },
            playHaptic: { [coordinator] event, key in
                coordinator.haptics.play(event, scope: hapticScope, dedupeKey: key)
            }
        )
    }
}

/// A screen on a desk, with the code on it a little turned.
struct AidenDemoPairingFeed: View {
    let demo: AidenDemoPairingCamera
    let isHeld: Bool
    let onSightings: ([AidenScanSighting]) -> Void
    let onCamera: (AidenPairingCamera) -> Void

    @State private var code: String?
    @State private var picture: Image?
    /// Read as each picture is taken: the first ones come while the page is
    /// still being laid out.
    @State private var size = CGSize.zero

    private static let turn = Angle.degrees(-7)

    var body: some View {
        GeometryReader { proxy in
            let (side, center) = Self.place(in: proxy.size)
            ZStack {
                LinearGradient(colors: [Color(white: 0.52), Color(white: 0.3)], startPoint: .top, endPoint: .bottom)
                RoundedRectangle(cornerRadius: 12)
                    .fill(Color(white: 0.94))
                    .frame(width: side * 2.1, height: side * 1.5)
                    .rotationEffect(Self.turn)
                    .position(center)
                if let picture {
                    picture
                        .interpolation(.none)
                        .resizable()
                        .frame(width: side, height: side)
                        .rotationEffect(Self.turn)
                        .position(center)
                }
            }
            .onChange(of: proxy.size, initial: true) { size = $1 }
            .task(id: isHeld) {
                guard !isHeld else { return }
                if code == nil { await begin() }
                guard demo.scene != .busy, let code else { return }
                while !Task.isCancelled {
                    let (side, center) = Self.place(in: size)
                    onSightings([AidenScanSighting(value: code, quad: quad(side: side, center: center))])
                    try? await Task.sleep(for: .milliseconds(200))
                }
            }
        }
    }

    private static func place(in size: CGSize) -> (side: CGFloat, center: CGPoint) {
        (min(size.width, size.height) * 0.3, CGPoint(x: size.width * 0.56, y: size.height * 0.44))
    }

    private func begin() async {
        code = demo.code()
        if let code { picture = Self.draw(code) }
        try? await Task.sleep(for: .milliseconds(300))
        guard !Task.isCancelled else { return }
        onCamera(demo.scene == .busy ? .paused(.inUseElsewhere) : .scanning)
        // Long enough to see the frame at rest.
        try? await Task.sleep(for: .milliseconds(1_800))
    }

    private func quad(side: CGFloat, center: CGPoint) -> AidenScanQuad {
        let turned = [(-1, -1), (1, -1), (1, 1), (-1, 1)].map { x, y -> CGPoint in
            let point = CGPoint(x: CGFloat(x) * side / 2, y: CGFloat(y) * side / 2)
            return CGPoint(
                x: center.x + point.x * cos(Self.turn.radians) - point.y * sin(Self.turn.radians),
                y: center.y + point.x * sin(Self.turn.radians) + point.y * cos(Self.turn.radians)
            )
        }
        return AidenScanQuad(corners: turned) ?? AidenScanQuad(CGRect(x: center.x - side / 2, y: center.y - side / 2, width: side, height: side))
    }

    private static func draw(_ code: String) -> Image? {
        let filter = CIFilter.qrCodeGenerator()
        filter.message = Data(code.utf8)
        guard let output = filter.outputImage,
              let image = CIContext().createCGImage(output, from: output.extent) else { return nil }
        return Image(decorative: image, scale: 1)
    }
}
#endif
