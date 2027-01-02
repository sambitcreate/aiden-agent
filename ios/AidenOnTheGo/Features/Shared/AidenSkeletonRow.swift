import SwiftUI

/// A placeholder row inside an `AidenGroupedCard` while a cold load runs:
/// an icon dot and two bars at a row's height, softly pulsing. Under Reduce
/// Motion or Low Power it holds still. Warm refreshes keep the last rows in
/// place and never show it. VoiceOver reads the group as loading once.
struct AidenSkeletonRow: View {
    var showsIcon = true
    /// The title bar's share of the row's width.
    var titleWidth: CGFloat = 0.55
    var showsSubtitle = true

    @Environment(\.aidenPalette) private var palette

    init(showsIcon: Bool = true, titleWidth: CGFloat = 0.55, showsSubtitle: Bool = true) {
        self.showsIcon = showsIcon
        self.titleWidth = titleWidth
        self.showsSubtitle = showsSubtitle
    }

    var body: some View {
        HStack(spacing: AidenSpacing.m) {
            if showsIcon {
                Circle()
                    .fill(bar)
                    .frame(width: 22, height: 22)
                    .frame(width: AidenSettingsTokens.iconColumnWidth)
            }
            GeometryReader { proxy in
                VStack(alignment: .leading, spacing: 6) {
                    Capsule().fill(bar).frame(width: proxy.size.width * titleWidth, height: 10)
                    if showsSubtitle {
                        Capsule().fill(bar).frame(width: proxy.size.width * titleWidth * 0.6, height: 8)
                    }
                }
                .frame(maxHeight: .infinity, alignment: .center)
            }
        }
        .padding(.horizontal, AidenSettingsTokens.rowHPadding)
        .frame(height: AidenSettingsTokens.rowMinHeight)
        .aidenSkeletonPulse(isActive: true)
        .aidenSeparatorInset(AidenSettingsTokens.separatorInset(iconColumn: showsIcon ? AidenSettingsTokens.iconColumnWidth : nil))
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Loading")
    }

    private var bar: Color { Self.fill(palette) }

    /// The tint every skeleton shape uses, so loading outlines match.
    static func fill(_ palette: AidenPalette) -> Color { palette.foreground.opacity(0.08) }

    /// Shared repeating placeholder pulse, stopped cleanly without animation
    /// when inactive or under Reduce Motion / Low Power Mode.
    static let pulseAnimation: Animation = .easeInOut(duration: 0.9).repeatForever(autoreverses: true)
}

private struct AidenSkeletonPulseModifier: ViewModifier {
    let isActive: Bool
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.aidenLowPowerMode) private var lowPowerMode
    @State private var dimmed = false

    private var shouldPulse: Bool { isActive && !(reduceMotion || lowPowerMode) }

    func body(content: Content) -> some View {
        content
            .opacity(shouldPulse && dimmed ? 0.55 : 1)
            .task(id: shouldPulse) {
                guard shouldPulse else {
                    withAnimation(nil) { dimmed = false }
                    return
                }
                withAnimation(AidenSkeletonRow.pulseAnimation) { dimmed = true }
            }
    }
}

extension View {
    func aidenSkeletonPulse(isActive: Bool) -> some View {
        modifier(AidenSkeletonPulseModifier(isActive: isActive))
    }
}

#Preview("Skeleton rows") {
    VStack(spacing: AidenSpacing.l) {
        AidenGroupedCard {
            AidenSkeletonRow()
            AidenSkeletonRow(titleWidth: 0.4)
            AidenSkeletonRow(showsSubtitle: false)
        }
        AidenStatHero(value: "", caption: "Tokens this week", isPlaceholder: true)
    }
    .padding()
}
