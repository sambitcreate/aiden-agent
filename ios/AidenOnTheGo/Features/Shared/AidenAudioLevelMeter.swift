import SwiftUI

/// A few rounded bars that rise with the microphone's level while the person
/// speaks: beside the composer's recording button and on the voice sheet.
/// Under Reduce Motion the bars hold one still level instead of moving.
struct AidenAudioLevelMeter: View {
    /// Recent levels, oldest first, each linear 0...1.
    let levels: [Float]
    var barCount = 5
    var barWidth: CGFloat = 4
    var maxHeight: CGFloat = 24
    var tint: Color?

    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion

    /// The smallest bar, as a share of the full height, so a silent meter
    /// still shows it's listening.
    static var floor: Double { 0.15 }

    /// Each bar's height as a share of the full height, newest at the end:
    /// the last `count` levels, clamped to 0...1, raised to `floor`, and
    /// padded at the front with `floor` while too few levels have arrived.
    static func barHeights(levels: [Float], count: Int, floor: Double = floor) -> [Double] {
        guard count > 0 else { return [] }
        let recent = levels.suffix(count).map { level -> Double in
            let value = Double(level)
            guard value.isFinite else { return floor }
            return max(floor, min(1, value))
        }
        return Array(repeating: floor, count: count - recent.count) + recent
    }

    /// One steady shape for Reduce Motion: the average level, in a fixed arch.
    static func stillHeights(levels: [Float], count: Int, floor: Double = floor) -> [Double] {
        let live = barHeights(levels: levels, count: count, floor: floor)
        guard !live.isEmpty else { return [] }
        let mean = live.reduce(0, +) / Double(live.count)
        let middle = Double(count - 1) / 2
        return (0..<count).map { index in
            let distance = middle == 0 ? 0 : abs(Double(index) - middle) / middle
            return max(floor, mean * (1 - 0.4 * distance))
        }
    }

    var body: some View {
        let heights =
            reduceMotion
            ? Self.stillHeights(levels: levels, count: barCount)
            : Self.barHeights(levels: levels, count: barCount)
        HStack(alignment: .center, spacing: barWidth * 0.75) {
            ForEach(heights.indices, id: \.self) { index in
                Capsule()
                    .fill(tint ?? palette.foreground)
                    .frame(width: barWidth, height: max(barWidth, maxHeight * heights[index]))
            }
        }
        .frame(height: maxHeight)
        .animation(reduceMotion ? nil : .snappy(duration: 0.12), value: heights)
        .accessibilityHidden(true)
    }
}

#Preview("Audio level meter") {
    VStack(spacing: AidenSpacing.l) {
        AidenAudioLevelMeter(levels: [0.1, 0.4, 0.9, 0.6, 0.3])
        AidenAudioLevelMeter(levels: [0.2], barCount: 7, maxHeight: 36)
        AidenAudioLevelMeter(levels: [])
    }
    .padding()
}
