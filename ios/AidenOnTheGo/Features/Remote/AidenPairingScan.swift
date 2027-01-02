import SwiftUI

// What the scan screen works out without a camera or a view: which page the
// camera's state calls for, what a code is, and where the frame goes.

/// Where the phone's camera stands while pairing.
enum AidenPairingCamera: Equatable, Sendable {
    /// The system is asking the person for access.
    case asking
    /// Allowed, and waiting for the first picture.
    case starting
    case scanning
    case paused(Pause)
    /// The person turned camera access off for the app.
    case denied
    /// A profile or Screen Time turned it off.
    case restricted
    /// This device has no camera the app can use.
    case unavailable
    /// There is one, and it wouldn't start.
    case failed

    /// Why the system took the camera away for now.
    enum Pause: Equatable, Sendable {
        case inUseElsewhere, besideAnotherApp, tooHot

        var line: String {
            switch self {
            case .inUseElsewhere: String(localized: "Another app is using the camera. Scanning starts again when it's free.")
            case .besideAnotherApp: String(localized: "The camera can't run beside another app. Make Aiden full screen, or enter the address and code.")
            case .tooHot: String(localized: "The camera is paused while this device cools down.")
            }
        }
    }

    /// What the page to type on says about the camera, or nil while there is
    /// a camera to scan with.
    var notice: AidenPairingCameraNotice? {
        switch self {
        case .asking, .starting, .scanning, .paused: nil
        case .denied: .init(
            text: String(localized: "Camera access is off. Turn it on in Settings to scan, or enter the address and code."),
            offersSettings: true
        )
        case .restricted: .init(text: String(localized: "Camera use is restricted on this device. Enter the address and code instead."))
        case .unavailable: .init(text: String(localized: "This device has no camera. Enter the address and code instead."))
        case .failed: .init(text: String(localized: "The camera can't start. Enter the address and code instead."))
        }
    }
}

struct AidenPairingCameraNotice: Equatable, Sendable {
    let text: String
    var offersSettings = false
}

// MARK: - Codes

/// What a QR code in view turned out to be. Only `pairing` is ever tried.
enum AidenScannedCode: Equatable, Sendable {
    case pairing(AidenRemotePairing.PairingPayload)
    case expired
    /// Aiden's, but damaged or from a version this app can't pair with.
    case unusable
    case notAiden

    static func classify(_ value: String, now: Date) -> Self {
        guard let payload = try? AidenRemoteJSONDecoder.decodePairingPayload(from: Data(value.utf8)) else {
            return value.contains(#""aiden-pairing"#) ? .unusable : .notAiden
        }
        do {
            return .pairing(try payload.validated(at: now))
        } catch AidenPairingBootstrapError.expired {
            return .expired
        } catch {
            return .unusable
        }
    }

    /// What the screen says about a code it won't try.
    var refusal: String? {
        switch self {
        case .pairing: nil
        case .expired: String(localized: "That code has expired. Make a new one on your computer.")
        case .unusable: String(localized: "That code can't be used. Make a new one on your computer.")
        case .notAiden: String(localized: "That isn't an Aiden code. Look in Settings, then Connections, on your computer.")
        }
    }

    /// The name to connect to, before the computer has said its own: a paired
    /// computer with this identity and key, or one nearby with this identity
    /// and address, or the address. The code and what a nearby computer says
    /// about itself aren't authenticated, so the identity alone could be anyone's.
    static func connectingName(
        for payload: AidenRemotePairing.PairingPayload,
        paired: [AidenInstallation],
        nearby: [AidenDiscoveredAgent]
    ) -> String {
        let bootstrap = payload.bootstrap
        if let known = paired.first(where: {
            $0.id == bootstrap.instanceId && $0.serverSpkiSha256 == bootstrap.serverSpkiSha256
        }) { return known.name }
        if let host = bootstrap.endpoint.host?.lowercased(),
           let found = nearby.first(where: {
               $0.id == bootstrap.instanceId
                   && $0.endpoint.flatMap { URL(string: $0)?.host?.lowercased() } == host
           }) {
            return found.name
        }
        return AidenPairingInputParser.compactDisplayAddress(bootstrap.endpoint.absoluteString)
    }
}

/// Every code the camera sees, and which of them count.
struct AidenScanReader: Equatable, Sendable {
    /// How long a code must be out of sight to be tried again after it failed.
    static let blockedFor: TimeInterval = 1.5
    /// How long a code that isn't Aiden's stays in view before it is mentioned.
    static let mentionAfter: TimeInterval = 0.8
    static let forgetAfter: TimeInterval = 2

    struct Read: Equatable, Sendable {
        let value: String
        let payload: AidenRemotePairing.PairingPayload
    }

    private struct Sighting: Equatable, Sendable {
        let value: String
        let code: AidenScannedCode
        let first: Date
        var last: Date
    }

    private struct Blocked: Equatable, Sendable {
        let value: String
        var last: Date
    }

    private var blocked: Blocked?
    private var refused: Sighting?
    /// The code in view that can't be used, once it is worth a mention.
    private(set) var notice: AidenScannedCode?

    /// The code to pair with among those in one picture, nearest the frame
    /// first. Of those that can't be used, only the nearest is mentioned.
    mutating func saw(_ values: [String], at now: Date) -> Read? {
        var unusable: (value: String, code: AidenScannedCode)?
        for value in values where !isBlocked(value, at: now) {
            if let refused, refused.value == value {
                unusable = unusable ?? (value, refused.code)
                continue
            }
            switch AidenScannedCode.classify(value, now: now) {
            case .pairing(let payload):
                refused = nil
                notice = nil
                return Read(value: value, payload: payload)
            case let code:
                unusable = unusable ?? (value, code)
            }
        }
        if let unusable { mention(unusable.value, unusable.code, at: now) }
        return nil
    }

    /// Passes over this code while it stays in view, so one that failed isn't
    /// tried again on every picture. Looking away and back tries it again.
    mutating func block(_ value: String, at now: Date) {
        blocked = Blocked(value: value, last: now)
    }

    /// Drops the mention of a code that has left the picture.
    mutating func settle(at now: Date) {
        guard let refused, now.timeIntervalSince(refused.last) >= Self.forgetAfter else { return }
        self.refused = nil
        notice = nil
    }

    private mutating func isBlocked(_ value: String, at now: Date) -> Bool {
        guard let blocked, blocked.value == value else { return false }
        guard now.timeIntervalSince(blocked.last) < Self.blockedFor else {
            self.blocked = nil
            return false
        }
        self.blocked?.last = now
        return true
    }

    private mutating func mention(_ value: String, _ code: AidenScannedCode, at now: Date) {
        settle(at: now)
        if refused?.value == value {
            refused?.last = now
        } else {
            refused = Sighting(value: value, code: code, first: now, last: now)
        }
        // A poster passes by; an Aiden code was meant.
        guard code != .notAiden || now.timeIntervalSince(refused?.first ?? now) >= Self.mentionAfter else {
            notice = nil
            return
        }
        notice = code
    }
}

// MARK: - What the screen says

/// What the scan screen is doing, in the order a person meets it.
enum AidenScanPhase: Equatable, Sendable {
    case looking(String)
    case connecting(name: String)
    case connected(name: String)
    case failed(name: String, reason: String)

    static let pointAtCode = String(localized: "Point at the code on your computer. It's in Settings, then Connections.")

    /// - Parameter name: what the code that was read is connecting to.
    static func resolve(
        attempt: AidenPairingAttemptMachine.State,
        camera: AidenPairingCamera,
        notice: AidenScannedCode?,
        name: String
    ) -> Self {
        switch attempt {
        case .attempting(let attempt) where attempt.isScan: return .connecting(name: name)
        case .succeeded(let attempt) where attempt.isScan: return .connected(name: name)
        case .failed(let reason, let attempt) where attempt.isScan: return .failed(name: name, reason: reason)
        case .entering, .attempting, .stopping, .failed, .succeeded: break
        }
        if case .paused(let pause) = camera { return .looking(pause.line) }
        return .looking(notice?.refusal ?? pointAtCode)
    }

    /// The frame is on the code, and the picture stands still under it.
    var holdsCode: Bool {
        switch self {
        case .connecting, .connected: true
        case .looking, .failed: false
        }
    }

    var title: String {
        switch self {
        case .looking(let line): line
        case .connecting(let name): String(localized: "Connecting to \(name)…")
        case .connected(let name): String(localized: "Connected to \(name)")
        case .failed(let name, _): String(localized: "Couldn't connect to \(name)")
        }
    }

    /// What VoiceOver says as this begins, or nil for what it can read itself.
    var announcement: String? {
        switch self {
        case .looking(let line): line == Self.pointAtCode ? nil : line
        case .connecting(let name): String(localized: "Code found. Connecting to \(name).")
        case .connected: title
        case .failed(_, let reason): "\(title). \(reason)"
        }
    }
}

// MARK: - The frame

/// Four corners in screen order, which the frame runs between.
struct AidenScanQuad: Equatable, Sendable {
    var topLeft: CGPoint
    var topRight: CGPoint
    var bottomRight: CGPoint
    var bottomLeft: CGPoint

    init(_ rect: CGRect) {
        topLeft = CGPoint(x: rect.minX, y: rect.minY)
        topRight = CGPoint(x: rect.maxX, y: rect.minY)
        bottomRight = CGPoint(x: rect.maxX, y: rect.maxY)
        bottomLeft = CGPoint(x: rect.minX, y: rect.maxY)
    }

    /// The camera lists a code's corners from the code's own top left, so one
    /// that is sideways or mirrored would spin the frame or cross it over.
    /// These are put in the order the screen shows them.
    init?(corners: [CGPoint]) {
        guard corners.count == 4 else { return nil }
        let center = CGPoint(x: corners.map(\.x).reduce(0, +) / 4, y: corners.map(\.y).reduce(0, +) / 4)
        let clockwise = corners.sorted {
            atan2($0.y - center.y, $0.x - center.x) < atan2($1.y - center.y, $1.x - center.x)
        }
        topLeft = clockwise[0]
        topRight = clockwise[1]
        bottomRight = clockwise[2]
        bottomLeft = clockwise[3]
    }

    var corners: [CGPoint] { [topLeft, topRight, bottomRight, bottomLeft] }

    var center: CGPoint {
        CGPoint(x: corners.map(\.x).reduce(0, +) / 4, y: corners.map(\.y).reduce(0, +) / 4)
    }

    var side: CGFloat {
        zip(corners, corners.dropFirst() + [topLeft]).map { hypot($1.x - $0.x, $1.y - $0.y) }.reduce(0, +) / 4
    }

    /// Clear of the code's edges, and never too small to hold the check.
    func around(margin: CGFloat = 0.12, minimumSide: CGFloat = 72) -> Self {
        guard side > 0 else { return self }
        let scale = max(1 + margin, minimumSide / side)
        let center = center
        func grown(_ point: CGPoint) -> CGPoint {
            CGPoint(x: center.x + (point.x - center.x) * scale, y: center.y + (point.y - center.y) * scale)
        }
        var quad = self
        quad.topLeft = grown(topLeft)
        quad.topRight = grown(topRight)
        quad.bottomRight = grown(bottomRight)
        quad.bottomLeft = grown(bottomLeft)
        return quad
    }
}

extension AidenScanQuad: Animatable {
    typealias Pair = AnimatablePair<CGPoint.AnimatableData, CGPoint.AnimatableData>

    var animatableData: AnimatablePair<Pair, Pair> {
        get {
            AnimatablePair(
                AnimatablePair(topLeft.animatableData, topRight.animatableData),
                AnimatablePair(bottomRight.animatableData, bottomLeft.animatableData)
            )
        }
        set {
            topLeft.animatableData = newValue.first.first
            topRight.animatableData = newValue.first.second
            bottomRight.animatableData = newValue.second.first
            bottomLeft.animatableData = newValue.second.second
        }
    }
}

/// Where the scan screen puts its frame, and whether its words go under the
/// picture or beside it.
struct AidenScanLayout: Equatable, Sendable {
    static let controlsWidth: CGFloat = 420

    /// The whole screen.
    let size: CGSize
    let insets: EdgeInsets
    /// The words and buttons, without the safe area.
    let controlsHeight: CGFloat
    /// A phone on its side.
    let isCompactHeight: Bool

    /// The words' share of the screen on a phone on its side.
    var sideWidth: CGFloat { min((size.width - insets.leading - insets.trailing) * 0.44, Self.controlsWidth) }

    /// The square the frame rests on, a little above the middle of the room
    /// it has. It only gives way to the words when they would meet.
    var frame: CGRect {
        let free = CGRect(
            x: insets.leading,
            y: insets.top,
            width: size.width - insets.leading - insets.trailing - (isCompactHeight ? sideWidth : 0),
            height: size.height - insets.top - (isCompactHeight ? insets.bottom : insets.bottom + controlsHeight)
        )
        let side = max(min(free.width - 2 * AidenSpacing.xxxl, free.height - 2 * AidenSpacing.xxl, 280), 96)
        let resting = isCompactHeight ? free.midY : min(max(size.height * 0.4, free.minY + side / 2), free.midY)
        return CGRect(x: free.midX - side / 2, y: resting - side / 2, width: side, height: side)
    }
}
