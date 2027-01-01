import SwiftUI

/// What the scan screen has read, and what it makes of it.
@MainActor
@Observable
final class AidenScanModel {
    private(set) var notice: AidenScannedCode?
    /// The code being paired with, or the one that just failed, as the screen
    /// showed it. Nil when it is tried again out of sight.
    private(set) var quad: AidenScanQuad?
    private(set) var payload: AidenRemotePairing.PairingPayload?
    @ObservationIgnored private var value: String?
    @ObservationIgnored private var lastSeen: (quad: AidenScanQuad, at: Date)?
    /// From a code being read until the camera looks again. The picture can
    /// come back before the screen says so.
    @ObservationIgnored private var isHeld = false
    @ObservationIgnored private var reader = AidenScanReader()

    /// The code to pair with, when one of these is. `target` is the middle of
    /// the frame: with several in view, the person means the one in it.
    func saw(_ sightings: [AidenScanSighting], near target: CGPoint, at now: Date = .now) -> String? {
        guard !isHeld else { return nil }
        func distance(_ sighting: AidenScanSighting) -> CGFloat {
            hypot(sighting.quad.center.x - target.x, sighting.quad.center.y - target.y)
        }
        let nearest = sightings.sorted { distance($0) < distance($1) }
        if let known = nearest.first(where: { $0.value == value }) { lastSeen = (known.quad, now) }
        let read = reader.saw(nearest.map(\.value), at: now)
        if notice != reader.notice { notice = reader.notice }
        guard let read else { return nil }
        isHeld = true
        value = read.value
        payload = read.payload
        quad = nearest.first { $0.value == read.value }?.quad
        return read.value
    }

    /// The last code is being tried once more, wherever it is in the picture now.
    func hold(at now: Date = .now) {
        isHeld = true
        quad = lastSeen.flatMap { now.timeIntervalSince($0.at) < 0.5 ? $0.quad : nil }
    }

    /// The camera reads again. The last code is still in front of it.
    func lookAgain(at now: Date = .now) {
        isHeld = false
        if let value { reader.block(value, at: now) }
    }

    func settle(at now: Date = .now) {
        reader.settle(at: now)
        if notice != reader.notice { notice = reader.notice }
    }
}

/// The camera over the whole screen, one frame, what it is doing in words, and
/// the way to type the code. The frame closes onto a code that was read. It is
/// drawn for a dark surface, which the page gives it.
struct AidenScanScreen<Feed: View>: View {
    let phase: AidenScanPhase
    /// The code the frame closes onto.
    let quad: AidenScanQuad?
    /// The first picture is up.
    let isShowingPicture: Bool
    let nearby: [AidenDiscoveredAgent]
    /// Where the frame rests, for telling which code is meant.
    let onFrame: (CGPoint) -> Void
    let onUse: (AidenDiscoveredAgent) -> Void
    let onManualEntry: () -> Void
    let onRetry: () -> Void
    let onStop: () -> Void
    @ViewBuilder let feed: () -> Feed

    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.accessibilityReduceTransparency) private var reduceTransparency
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @Environment(\.verticalSizeClass) private var verticalSizeClass
    @State private var controlsHeight: CGFloat = 0

    var body: some View {
        GeometryReader { proxy in
            let insets = proxy.safeAreaInsets
            let layout = AidenScanLayout(
                size: CGSize(
                    width: proxy.size.width + insets.leading + insets.trailing,
                    height: proxy.size.height + insets.top + insets.bottom
                ),
                insets: insets,
                controlsHeight: controlsHeight,
                isCompactHeight: verticalSizeClass == .compact
            )
            ZStack {
                palette.canvas
                feed()
                    .opacity(isShowingPicture ? 1 : 0)
                    .aidenAnimation(.fade, value: isShowingPicture)
                    .accessibilityHidden(true)
                AidenScanFrame(resting: AidenScanQuad(layout.frame), code: phase.holdsCode ? quad : nil, isConnected: isConnected)
                    .accessibilityElement()
                    .accessibilityLabel("Camera viewfinder. Point it at the pairing code on your computer.")
                    .accessibilityIdentifier("pairing-viewfinder")
                shade(layout)
                controls(layout)
            }
            .ignoresSafeArea()
            .onChange(of: layout.frame, initial: true) { _, frame in
                onFrame(CGPoint(x: frame.midX, y: frame.midY))
            }
        }
        .background(palette.canvas.ignoresSafeArea())
        .onChange(of: phase) { _, phase in
            if let announcement = phase.announcement {
                AccessibilityNotification.Announcement(announcement).post()
            }
        }
    }

    private var isConnected: Bool {
        if case .connected = phase { return true }
        return false
    }

    private var failure: String? {
        if case .failed(_, let reason) = phase { return reason }
        return nil
    }

    // MARK: - Words and buttons

    /// What the camera sees can be white. The words stay readable on it.
    private func shade(_ layout: AidenScanLayout) -> some View {
        let fade = AidenSpacing.xxxl * 2
        let length = layout.isCompactHeight
            ? layout.sideWidth + layout.insets.trailing
            : controlsHeight + max(layout.insets.bottom, AidenSpacing.l)
        let color = palette.canvas.opacity(reduceTransparency ? 1 : 0.85)
        return LinearGradient(
            stops: [
                .init(color: palette.canvas.opacity(0), location: 0),
                .init(color: color, location: fade / (length + fade)),
                .init(color: color, location: 1),
            ],
            startPoint: layout.isCompactHeight ? .leading : .top,
            endPoint: layout.isCompactHeight ? .trailing : .bottom
        )
        .frame(
            width: layout.isCompactHeight ? length + fade : nil,
            height: layout.isCompactHeight ? nil : length + fade
        )
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: layout.isCompactHeight ? .trailing : .bottom)
        .allowsHitTesting(false)
        .accessibilityHidden(true)
    }

    private func controls(_ layout: AidenScanLayout) -> some View {
        // Words at their largest scroll before they take the frame's room or
        // push a button off the screen. On its side a phone has no room for
        // both, so everything scrolls. Why it failed matters more than the frame.
        let share = layout.isCompactHeight ? 1 : failure == nil ? 0.62 : 0.75
        let room = (layout.size.height - layout.insets.top - layout.insets.bottom) * share
        return ViewThatFits(in: .vertical) {
            controlStack(room) { words }
            if layout.isCompactHeight {
                ScrollView { controlStack(room) { words } }
            } else {
                controlStack(room) {
                    ScrollView { words }
                }
            }
        }
        .scrollBounceBehavior(.basedOnSize)
        .frame(maxHeight: room, alignment: .bottom)
        .frame(maxWidth: layout.isCompactHeight ? layout.sideWidth : AidenScanLayout.controlsWidth)
        .padding(.horizontal, layout.isCompactHeight ? 0 : AidenSpacing.xl)
        .padding(.leading, layout.isCompactHeight ? 0 : layout.insets.leading)
        .padding(.trailing, layout.insets.trailing)
        .padding(.bottom, layout.isCompactHeight ? 0 : max(layout.insets.bottom, AidenSpacing.l))
        .frame(
            maxWidth: .infinity,
            maxHeight: .infinity,
            alignment: layout.isCompactHeight ? .trailing : .bottom
        )
    }

    private func controlStack(_ room: CGFloat, @ViewBuilder words: () -> some View) -> some View {
        VStack(spacing: AidenSpacing.l) {
            words()
            Group {
                nextStep
                entryButton
            }
            .fixedSize(horizontal: false, vertical: true)
        }
        .padding(.vertical, AidenSpacing.s)
        .onGeometryChange(for: CGFloat.self) { min($0.size.height, room) } action: { controlsHeight = $0 }
        .aidenAnimation(.change, value: phase)
        .aidenAnimation(.change, value: nearby)
    }

    private var words: some View {
        VStack(spacing: AidenSpacing.xs) {
            HStack(spacing: AidenSpacing.s) {
                if case .connecting = phase {
                    ProgressView()
                        .controlSize(.small)
                        .tint(palette.foreground)
                        .accessibilityHidden(true)
                }
                Text(phase.title)
                    .aidenType(.rowTitle)
                    .fontWeight(isPlainLine ? .regular : .semibold)
            }
            if let failure {
                Text(failure).aidenType(.control)
            }
        }
        .id(phase.title)
        .transition(.aidenReplace)
        .foregroundStyle(palette.foreground)
        .multilineTextAlignment(.center)
        .fixedSize(horizontal: false, vertical: true)
        .frame(maxWidth: .infinity)
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("pairing-status")
    }

    private var isPlainLine: Bool {
        if case .looking = phase { return true }
        return false
    }

    /// What else there is to do here: try what failed again, or use a computer
    /// on this Wi-Fi. It keeps its room while the frame is on a code, so the
    /// words don't drop as they change.
    @ViewBuilder private var nextStep: some View {
        if failure != nil {
            Button("Try again", action: onRetry)
                .buttonStyle(AidenCapsuleButtonStyle(kind: .primary, fullWidth: true))
                .transition(.opacity)
        } else if let first = nearby.first, !dynamicTypeSize.isAccessibilitySize {
            // At the largest text the page to type on lists them.
            nearbyRow(first)
                .opacity(phase.holdsCode ? 0 : 1)
                .disabled(phase.holdsCode)
                .accessibilityHidden(phase.holdsCode)
                .transition(.aidenArrive(reduceMotion: reduceMotion))
        }
    }

    private func nearbyRow(_ first: AidenDiscoveredAgent) -> some View {
        let isOne = nearby.count == 1
        return Button {
            isOne ? onUse(first) : onManualEntry()
        } label: {
            HStack(spacing: AidenSpacing.m) {
                VStack(alignment: .leading, spacing: 2) {
                    Text(isOne ? first.name : String(localized: "\(nearby.count) computers nearby"))
                        .aidenType(.rowTitle)
                        .foregroundStyle(palette.foreground)
                        .lineLimit(2)
                    Text("On this Wi-Fi")
                        .aidenType(.footnote)
                        .foregroundStyle(palette.secondary)
                }
                .multilineTextAlignment(.leading)
                Spacer(minLength: AidenSpacing.s)
                Text(isOne ? "Use" : "Choose")
                    .aidenType(.control)
                    .fontWeight(.semibold)
                    .foregroundStyle(palette.foreground)
                    .padding(.horizontal, AidenSpacing.l)
                    .frame(minHeight: 36)
                    .background(palette.softFill, in: Capsule())
            }
            .frame(minHeight: AidenSettingsTokens.minimumHitSize)
            .contentShape(Rectangle())
        }
        .buttonStyle(AidenPressStyle())
        .disabled(isOne && first.endpoint == nil)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(isOne ? Text("\(first.name), on this Wi-Fi") : Text("\(nearby.count) computers nearby"))
        .accessibilityHint(isOne ? Text("Fills in this computer's address") : Text("Lists them"))
        .accessibilityAddTraits(.isButton)
        .accessibilityIdentifier("pairing-nearby")
    }

    /// Typing the code, or taking back the attempt that is out. One button in
    /// one place, so the way out is where the finger already was.
    private var entryButton: some View {
        let isOut = phase.holdsCode
        return Button {
            isOut ? onStop() : onManualEntry()
        } label: {
            ZStack {
                Text(isOut ? "Cancel" : "Enter address and code")
                    .id(isOut)
                    .transition(.aidenReplace)
            }
        }
        .buttonStyle(AidenCapsuleButtonStyle(kind: .soft, fullWidth: true))
        .opacity(isConnected ? 0 : 1)
        .disabled(isConnected)
        .accessibilityHidden(isConnected)
    }
}

private extension AnyTransition {
    /// New words fade in where the old ones were. The old ones go at once, so
    /// two lines are never read through each other.
    static var aidenReplace: AnyTransition { .asymmetric(insertion: .opacity, removal: .identity) }
}

// MARK: - The frame

/// Four soft corners at rest. Given a code they run to it and meet around it,
/// a check draws inside, and the frame and check confirm once the computer has
/// agreed.
struct AidenScanFrame: View {
    let resting: AidenScanQuad
    let code: AidenScanQuad?
    let isConnected: Bool

    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.accessibilityReduceTransparency) private var reduceTransparency

    var body: some View {
        let isHeld = code != nil
        ZStack {
            marks(around: code?.around() ?? resting, isHeld: isHeld)
                // With nothing moving, one frame fades out as the other fades in.
                .id(reduceMotion && isHeld)
                .transition(.opacity)
        }
        // The curve that still fades under Reduce Motion.
        .aidenAnimation(isHeld || reduceMotion ? .confirm : .settle, value: code)
    }

    private func marks(around quad: AidenScanQuad, isHeld: Bool) -> some View {
        ZStack {
            // Everything but the code steps back.
            AidenScanWindow(quad: quad)
                .fill(AidenPalette.cameraScrim, style: FillStyle(eoFill: true))
                .opacity(isHeld ? 1 : 0.55)
            // Quiet dark fill over the code so the check stays legible on a bright screen.
            AidenScanFrameShape(quad: quad, closed: 1)
                .fill(palette.canvas.opacity(reduceTransparency ? 1 : 0.85))
                .opacity(isHeld ? 1 : 0)
            // Subtle success tint once connected, keeping the frame calm.
            AidenScanFrameShape(quad: quad, closed: 1)
                .fill(palette.success.opacity(AidenPalette.statusChipFillOpacity))
                .opacity(isHeld && isConnected ? 1 : 0)
                .aidenAnimation(.change, value: isConnected)
            AidenScanFrameShape(quad: quad, closed: isHeld ? 1 : 0)
                .stroke(
                    isConnected ? palette.successText : palette.foreground,
                    style: StrokeStyle(lineWidth: 4, lineCap: .round, lineJoin: .round)
                )
                .aidenAnimation(.change, value: isConnected)
            AidenScanCheck(isDrawn: isHeld)
                .stroke(
                    isConnected ? palette.successText : palette.foreground,
                    style: StrokeStyle(lineWidth: 5, lineCap: .round, lineJoin: .round)
                )
                .aidenAnimation(.change, value: isConnected)
                .frame(width: checkSide(quad), height: checkSide(quad))
                .position(quad.center)
        }
    }

    private func checkSide(_ quad: AidenScanQuad) -> CGFloat { min(quad.side * 0.5, 56) }
}

/// The screen with the frame's inside left clear.
private struct AidenScanWindow: Shape {
    var quad: AidenScanQuad

    var animatableData: AidenScanQuad.AnimatableData {
        get { quad.animatableData }
        set { quad.animatableData = newValue }
    }

    func path(in rect: CGRect) -> Path {
        var path = Path(rect)
        path.addPath(AidenScanFrameShape(quad: quad, closed: 1).path(in: rect))
        return path
    }
}

/// The frame's outline: its four corners, or all of it as `closed` nears 1.
struct AidenScanFrameShape: Shape {
    var quad: AidenScanQuad
    var closed: CGFloat

    var animatableData: AnimatablePair<AidenScanQuad.AnimatableData, CGFloat> {
        get { AnimatablePair(quad.animatableData, closed) }
        set {
            quad.animatableData = newValue.first
            closed = newValue.second
        }
    }

    func path(in rect: CGRect) -> Path {
        var path = Path()
        let corners = quad.corners
        let side = quad.side
        let radius = min(AidenRadius.card, side * 0.2)
        let isWhole = closed >= 1
        for (index, corner) in corners.enumerated() {
            let before = corners[(index + 3) % 4]
            let after = corners[(index + 1) % 4]
            func along(_ end: CGPoint) -> (start: CGPoint, arm: CGPoint) {
                let length = max(hypot(end.x - corner.x, end.y - corner.y), 1)
                let arm = radius + (min(side * 0.1, 20)) * (1 - closed) + (length / 2 - radius) * closed
                func point(_ distance: CGFloat) -> CGPoint {
                    CGPoint(x: corner.x + (end.x - corner.x) * distance / length, y: corner.y + (end.y - corner.y) * distance / length)
                }
                return (point(min(radius, length / 2)), point(min(arm, length / 2)))
            }
            let into = along(before)
            let out = along(after)
            if isWhole, index > 0 { path.addLine(to: into.arm) } else { path.move(to: into.arm) }
            path.addLine(to: into.start)
            path.addQuadCurve(to: out.start, control: corner)
            path.addLine(to: out.arm)
        }
        if isWhole { path.closeSubpath() }
        return path
    }
}

/// A check that draws itself from its short end.
private struct AidenScanCheck: Shape {
    var drawn: CGFloat

    init(isDrawn: Bool) { drawn = isDrawn ? 1 : 0 }

    var animatableData: CGFloat {
        get { drawn }
        set { drawn = newValue }
    }

    func path(in rect: CGRect) -> Path {
        guard drawn > 0.01 else { return Path() }
        var path = Path()
        path.move(to: CGPoint(x: rect.minX + rect.width * 0.18, y: rect.minY + rect.height * 0.54))
        path.addLine(to: CGPoint(x: rect.minX + rect.width * 0.42, y: rect.minY + rect.height * 0.76))
        path.addLine(to: CGPoint(x: rect.minX + rect.width * 0.84, y: rect.minY + rect.height * 0.28))
        return path.trimmedPath(from: 0, to: min(drawn, 1))
    }
}
