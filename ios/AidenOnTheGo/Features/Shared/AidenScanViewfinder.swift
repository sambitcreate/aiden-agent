import SwiftUI

/// The four corner brackets of a scan frame, each `length` long.
struct AidenViewfinderCorners: Shape {
    var length: CGFloat = 28
    var cornerRadius: CGFloat = AidenRadius.card

    func path(in rect: CGRect) -> Path {
        var path = Path()
        let r = min(cornerRadius, length)
        let l = max(length, r)
        // Top leading
        path.move(to: CGPoint(x: rect.minX, y: rect.minY + l))
        path.addLine(to: CGPoint(x: rect.minX, y: rect.minY + r))
        path.addQuadCurve(to: CGPoint(x: rect.minX + r, y: rect.minY), control: CGPoint(x: rect.minX, y: rect.minY))
        path.addLine(to: CGPoint(x: rect.minX + l, y: rect.minY))
        // Top trailing
        path.move(to: CGPoint(x: rect.maxX - l, y: rect.minY))
        path.addLine(to: CGPoint(x: rect.maxX - r, y: rect.minY))
        path.addQuadCurve(to: CGPoint(x: rect.maxX, y: rect.minY + r), control: CGPoint(x: rect.maxX, y: rect.minY))
        path.addLine(to: CGPoint(x: rect.maxX, y: rect.minY + l))
        // Bottom trailing
        path.move(to: CGPoint(x: rect.maxX, y: rect.maxY - l))
        path.addLine(to: CGPoint(x: rect.maxX, y: rect.maxY - r))
        path.addQuadCurve(to: CGPoint(x: rect.maxX - r, y: rect.maxY), control: CGPoint(x: rect.maxX, y: rect.maxY))
        path.addLine(to: CGPoint(x: rect.maxX - l, y: rect.maxY))
        // Bottom leading
        path.move(to: CGPoint(x: rect.minX + l, y: rect.maxY))
        path.addLine(to: CGPoint(x: rect.minX + r, y: rect.maxY))
        path.addQuadCurve(to: CGPoint(x: rect.minX, y: rect.maxY - r), control: CGPoint(x: rect.minX, y: rect.maxY))
        path.addLine(to: CGPoint(x: rect.minX, y: rect.maxY - l))
        return path
    }
}

/// A square scan window for pairing: the camera feed (or a placeholder while
/// the camera starts) clipped to a rounded square, with corner brackets and,
/// while scanning, a soft line that sweeps down. Under Reduce Motion the line
/// rests in the middle. The caller puts its camera preview in `content`.
struct AidenScanViewfinder<Content: View>: View {
    var isScanning = true
    /// The code was read: the brackets close in and turn to the success tint.
    var didRecognize = false
    /// What VoiceOver reads while no code has been read, when the caller's
    /// camera state calls for something other than the default instruction.
    var accessibilityText: Text?
    @ViewBuilder let content: () -> Content

    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @State private var sweep = false

    init(
        isScanning: Bool = true,
        didRecognize: Bool = false,
        accessibilityText: Text? = nil,
        @ViewBuilder content: @escaping () -> Content
    ) {
        self.isScanning = isScanning
        self.didRecognize = didRecognize
        self.accessibilityText = accessibilityText
        self.content = content
    }

    var body: some View {
        // The brackets sit on a live camera picture of any colour, so they
        // stay white with a soft shadow, as the system scanner's do; once the
        // code is read they take the palette's success tint.
        let bracket = didRecognize ? palette.success : Color.white
        GeometryReader { proxy in
            let side = min(proxy.size.width, proxy.size.height)
            ZStack {
                content()
                    .frame(width: side, height: side)
                    .clipShape(RoundedRectangle(cornerRadius: AidenRadius.card, style: .continuous))
                if isScanning, !didRecognize {
                    Capsule()
                        .fill(palette.success.opacity(0.7))
                        .frame(width: side * 0.7, height: 3)
                        .shadow(color: palette.success.opacity(0.5), radius: 6)
                        .offset(y: reduceMotion ? 0 : (sweep ? side * 0.32 : -side * 0.32))
                        .accessibilityHidden(true)
                }
                AidenViewfinderCorners()
                    .stroke(bracket, style: StrokeStyle(lineWidth: 4, lineCap: .round, lineJoin: .round))
                    .frame(width: side, height: side)
                    .scaleEffect(didRecognize && !reduceMotion ? 0.92 : 1)
                    .shadow(color: palette.scrim, radius: 2)
                    .accessibilityHidden(true)
            }
            .frame(width: proxy.size.width, height: proxy.size.height)
        }
        .aspectRatio(1, contentMode: .fit)
        .animation(reduceMotion ? nil : .snappy(duration: 0.25), value: didRecognize)
        .task(id: isScanning && !reduceMotion) {
            guard isScanning, !reduceMotion else {
                sweep = false
                return
            }
            withAnimation(.easeInOut(duration: 1.6).repeatForever(autoreverses: true)) { sweep = true }
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(
            didRecognize
                ? Text("Code found")
                : accessibilityText ?? Text("Camera viewfinder. Point it at the pairing code on your computer.")
        )
    }
}

extension AidenScanViewfinder where Content == AidenScanViewfinderPlaceholder {
    /// A viewfinder over the placeholder surface, while the camera starts or in previews.
    init(isScanning: Bool = true, didRecognize: Bool = false) {
        self.init(isScanning: isScanning, didRecognize: didRecognize) { AidenScanViewfinderPlaceholder() }
    }
}

/// The surface a viewfinder shows before the camera's first frame.
struct AidenScanViewfinderPlaceholder: View {
    @Environment(\.aidenPalette) private var palette

    var body: some View {
        ZStack {
            palette.foreground.opacity(0.82)
            Image(systemName: "qrcode")
                .font(.system(size: 64, weight: .light))
                .foregroundStyle(palette.canvas.opacity(0.35))
        }
    }
}

#Preview("Scan viewfinder") {
    VStack(spacing: AidenSpacing.xxl) {
        AidenScanViewfinder().frame(width: 260)
        AidenScanViewfinder(didRecognize: true).frame(width: 160)
    }
    .padding()
}
