import SwiftUI

/// The header of a compact page that draws its own bar: a round Back (or the
/// menu) on the left, the title in the middle, and at most one action on the
/// right. A tab root leaves the title out and shows it large on the page.
/// Place it in the page's top `safeAreaInset` or `safeAreaBar`, with the
/// navigation bar hidden.
struct AidenPageHeader<Leading: View, Trailing: View>: View {
    let title: LocalizedStringKey?
    let leading: () -> Leading
    let trailing: () -> Trailing
    @Environment(\.aidenPalette) private var palette

    init(
        title: LocalizedStringKey? = nil,
        @ViewBuilder leading: @escaping () -> Leading,
        @ViewBuilder trailing: @escaping () -> Trailing
    ) {
        self.title = title
        self.leading = leading
        self.trailing = trailing
    }

    var body: some View {
        AidenPageHeaderLayout {
            // Always three children, whatever the caller leaves empty.
            HStack(spacing: AidenSpacing.s) { leading() }
                .buttonStyle(AidenChromeIconButtonStyle())
            HStack(spacing: 0) {
                if let title {
                    Text(title)
                        .aidenType(.rowTitle)
                        .fontWeight(.semibold)
                        .foregroundStyle(palette.foreground)
                        .lineLimit(1)
                        .accessibilityAddTraits(.isHeader)
                        .accessibilityShowsLargeContentViewer()
                }
            }
            HStack(spacing: AidenSpacing.s) { trailing() }
                .buttonStyle(AidenChromeIconButtonStyle())
        }
        // A bar keeps its height, as the system's does; a held press shows
        // each item large.
        .dynamicTypeSize(...DynamicTypeSize.xxLarge)
        .frame(minHeight: AidenSettingsTokens.minimumHitSize)
        .padding(.horizontal, AidenSpacing.l)
        .padding(.top, AidenSpacing.xs)
        .padding(.bottom, AidenSpacing.s)
    }
}

extension AidenPageHeader where Leading == AidenPageHeaderBackButton {
    init(
        title: LocalizedStringKey? = nil,
        backIdentifier: String,
        onBack: @escaping () -> Void,
        @ViewBuilder trailing: @escaping () -> Trailing
    ) {
        self.init(
            title: title,
            leading: { AidenPageHeaderBackButton(identifier: backIdentifier, action: onBack) },
            trailing: trailing
        )
    }
}

extension AidenPageHeader where Leading == AidenPageHeaderBackButton, Trailing == EmptyView {
    init(title: LocalizedStringKey? = nil, backIdentifier: String, onBack: @escaping () -> Void) {
        self.init(title: title, backIdentifier: backIdentifier, onBack: onBack) { EmptyView() }
    }
}

struct AidenPageHeaderBackButton: View {
    let identifier: String
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Label("Back", systemImage: "chevron.backward")
        }
        .accessibilityIdentifier(identifier)
    }
}

/// Centres the title in the bar, then moves it aside only as far as a wider
/// side needs, and truncates it when the gap runs out.
struct AidenPageHeaderLayout: Layout {
    static let gap = AidenSpacing.m

    /// Where the title starts and how wide it may be.
    static func titleSpan(ideal: CGFloat, leading: CGFloat, trailing: CGFloat, in width: CGFloat) -> (x: CGFloat, width: CGFloat) {
        let start = leading > 0 ? leading + gap : 0
        let end = trailing > 0 ? width - trailing - gap : width
        let fitted = min(ideal, max(end - start, 0))
        let centred = (width - fitted) / 2
        return (min(max(centred, start), max(end - fitted, start)), fitted)
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let sizes = subviews.map { $0.sizeThatFits(.unspecified) }
        let ideal = sizes.map(\.width).reduce(0, +) + 2 * Self.gap
        return CGSize(
            width: proposal.width.map { $0.isFinite ? $0 : ideal } ?? ideal,
            height: sizes.map(\.height).max() ?? 0
        )
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        guard subviews.count == 3 else { return }
        let sizes = subviews.map { $0.sizeThatFits(.unspecified) }
        subviews[0].place(at: CGPoint(x: bounds.minX, y: bounds.midY), anchor: .leading, proposal: .unspecified)
        subviews[2].place(at: CGPoint(x: bounds.maxX, y: bounds.midY), anchor: .trailing, proposal: .unspecified)
        let title = Self.titleSpan(ideal: sizes[1].width, leading: sizes[0].width, trailing: sizes[2].width, in: bounds.width)
        subviews[1].place(
            at: CGPoint(x: bounds.minX + title.x, y: bounds.midY),
            anchor: .leading,
            proposal: ProposedViewSize(width: title.width, height: nil)
        )
    }
}

/// A bar's action in words (Catch up, Next, Save): a 44pt glass capsule beside
/// the round `AidenChromeIconButtonStyle` buttons.
struct AidenChromeTextButtonStyle: ButtonStyle {
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.isEnabled) private var isEnabled

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .aidenType(.control)
            .fontWeight(.semibold)
            .foregroundStyle(palette.foreground)
            .lineLimit(1)
            .fixedSize()
            .opacity(isEnabled ? (configuration.isPressed && reduceMotion ? 0.6 : 1) : 0.4)
            .padding(.horizontal, AidenSpacing.l)
            .frame(minHeight: AidenSettingsTokens.minimumHitSize)
            .contentShape(Capsule())
            .aidenChromeGlass(isInteractive: true, in: Capsule())
            .scaleEffect(configuration.isPressed && !reduceMotion ? 0.97 : 1)
            .aidenAnimation(.press, value: configuration.isPressed)
            .accessibilityShowsLargeContentViewer { configuration.label }
    }
}
