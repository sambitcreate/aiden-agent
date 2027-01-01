import SwiftUI

/// The voice of a Live call: a row of round bars that stand up while somebody
/// speaks and lie down to dots when nobody does. The newest moment is in the
/// middle and spreads outward as it gets older. Under Reduce Motion one still
/// shape fades in while somebody speaks.
struct AidenLiveVoiceBars: View {
    /// Recent levels, oldest first, each 0...1.
    let levels: [Float]
    let maxHeight: CGFloat
    let tint: Color

    static let count = 7
    private static let barWidth: CGFloat = 10
    /// Below this is the room, not a voice.
    private static let quiet: Float = 0.15
    /// Speech into a phone rarely gets louder than this.
    private static let loud: Float = 0.8
    /// How tall a bar can get, from the middle outward.
    private static let reach: [Double] = [1, 0.84, 0.64, 0.42]
    /// The levels of the one shape Reduce Motion shows for a voice.
    private static let still = [Float](repeating: 0.65, count: count)

    @Environment(\.aidenReduceMotion) private var reduceMotion

    /// Each bar's height as a share of the full height; 0 is a bar at rest.
    static func heights(_ levels: [Float]) -> [Double] {
        (0..<count).map { bar in
            let distance = abs(bar - count / 2)
            guard distance < levels.count else { return 0 }
            return reach[distance] * voice(levels[levels.count - 1 - distance])
        }
    }

    /// Somebody spoke in the last moments, short gaps between words included.
    static func isSpeaking(_ levels: [Float]) -> Bool {
        levels.contains { voice($0) > 0 }
    }

    private static func voice(_ level: Float) -> Double {
        guard level.isFinite else { return 0 }
        return Double(max(0, min(1, (level - quiet) / (loud - quiet))))
    }

    var body: some View {
        ZStack {
            if reduceMotion {
                let isSpeaking = Self.isSpeaking(levels)
                ZStack {
                    row(Self.heights([])).opacity(isSpeaking ? 0 : 1)
                    row(Self.heights(Self.still)).opacity(isSpeaking ? 1 : 0)
                }
                .aidenAnimation(.fade, value: isSpeaking)
            } else {
                let heights = Self.heights(levels)
                row(heights).aidenAnimation(.level, value: heights)
            }
        }
        .frame(height: maxHeight)
        .aidenAnimation(.change, value: tint)
        .accessibilityHidden(true)
    }

    private func row(_ heights: [Double]) -> some View {
        HStack(spacing: Self.barWidth) {
            ForEach(heights.indices, id: \.self) { bar in
                Capsule()
                    .fill(tint)
                    .frame(width: Self.barWidth, height: Self.barWidth + (maxHeight - Self.barWidth) * heights[bar])
            }
        }
    }
}

#Preview("Voice bars") {
    VStack(spacing: AidenSpacing.xxxl) {
        AidenLiveVoiceBars(levels: [0.3, 0.7, 0.5, 0.75], maxHeight: 120, tint: .primary)
        AidenLiveVoiceBars(levels: [], maxHeight: 120, tint: .secondary)
    }
}
