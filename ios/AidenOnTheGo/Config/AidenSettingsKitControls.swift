import SwiftUI

// The grouped-page kit's controls: status text, pill segmented control,
// swatches, a stat hero, a heatmap and a round icon button. See
// AidenSettingsKit.swift for the page, card and rows.

// MARK: - Status

/// What a status means. Shown as a coloured word (`AidenStatusText`), never
/// on a fill or in a border.
enum AidenStatusTone: Sendable, CaseIterable {
    case neutral
    case accent
    /// Live work. It has its own hue because the default theme's accent is ink.
    case working
    case success
    case warning
    case danger

    /// The colour of a mark or fill in this tone.
    func fillHex(_ palette: AidenPalette) -> String {
        switch self {
        case .neutral: palette.secondaryHex
        case .accent: palette.accentHex
        case .working: palette.activityHex
        case .success: palette.successHex
        case .warning: palette.warningHex
        case .danger: palette.dangerHex
        }
    }

    /// The colour of a word in this tone, at least 4.5:1 on the canvas, a
    /// grouped page and a raised surface. A neutral status is as quiet as the line around it.
    func textHex(_ palette: AidenPalette) -> String {
        switch self {
        case .neutral: palette.secondaryHex
        case .accent: palette.accentTextHex
        case .working: palette.activityTextHex
        case .success: palette.successTextHex
        case .warning: palette.warningTextHex
        case .danger: palette.dangerTextHex
        }
    }

    /// Warning and danger differ only by colour, so with Differentiate Without
    /// Colour on each carries its own symbol.
    var symbolWithoutColor: String? {
        switch self {
        case .danger: "xmark.octagon.fill"
        case .warning: "exclamationmark.triangle.fill"
        case .neutral, .accent, .working, .success: nil
        }
    }
}

/// A status as a coloured word, with an optional quieter detail after it:
/// "Needs approval · Aiden Agent". Dimmed, for a row whose machine is away,
/// the word takes the secondary ink. A new word fades in where the old one was.
struct AidenStatusText: View {
    private let text: LocalizedStringKey
    private let tone: AidenStatusTone
    private let detail: String?
    private let isDimmed: Bool
    private let step: AidenTypeScale

    @Environment(\.aidenPalette) private var palette
    @Environment(\.accessibilityDifferentiateWithoutColor) private var differentiateWithoutColor
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    /// `step` is `.rowValue` only where the word stands in for a row's value.
    init(
        _ text: LocalizedStringKey,
        tone: AidenStatusTone,
        detail: String? = nil,
        isDimmed: Bool = false,
        step: AidenTypeScale = .footnote
    ) {
        self.step = step
        self.text = text
        self.tone = tone
        self.detail = detail
        self.isDimmed = isDimmed
    }

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: AidenSpacing.xs) {
            if differentiateWithoutColor, let symbol = tone.symbolWithoutColor {
                Image(systemName: symbol)
                    .foregroundStyle(wordColor)
                    .accessibilityHidden(true)
            }
            line
                .lineLimit(dynamicTypeSize.isAccessibilitySize ? nil : 1)
                .contentTransition(.opacity)
        }
        .aidenType(step)
        .aidenAnimation(.change, value: text)
    }

    /// One `Text`, so the line wraps and is spoken as a whole.
    private var line: Text {
        let word = Text(text).foregroundStyle(wordColor)
        guard let detail else { return word }
        return Text("\(word)\(Text(verbatim: " · \(detail)").foregroundStyle(palette.secondary))")
    }

    private var wordColor: Color {
        Color(aidenHex: isDimmed ? palette.secondaryHex : tone.textHex(palette))
    }
}

extension AidenStatusTone {
    /// "Needs pairing · Last connected 3 hours ago" for a card row's second
    /// line, the word in this tone.
    func line(_ word: String, detail: String? = nil, _ palette: AidenPalette) -> LocalizedStringKey {
        let word = Text(verbatim: word).foregroundStyle(Color(aidenHex: textHex(palette)))
        guard let detail else { return "\(word)" }
        return "\(word) · \(detail)"
    }
}

/// The old name for a status with no detail. New code uses `AidenStatusText`.
struct AidenStatusChip: View {
    private let text: LocalizedStringKey
    private let tone: AidenStatusTone
    private let isDimmed: Bool

    init(_ text: LocalizedStringKey, tone: AidenStatusTone = .neutral, isDimmed: Bool = false) {
        self.text = text
        self.tone = tone
        self.isDimmed = isDimmed
    }

    var body: some View {
        AidenStatusText(text, tone: tone, isDimmed: isDimmed)
    }
}

// MARK: - Pill segmented control

/// The colours of a segmented control: a quiet track, a thumb one step above
/// it and foreground labels. That step alone is too faint to say what is
/// chosen, so the chosen label is also semibold, and Increase Contrast swaps
/// the thumb for the solid accent, or for ink where that accent is too faint.
struct AidenSegmentColors: Equatable {
    let trackHex: String
    let thumbHex: String
    let selectedLabelHex: String
    let labelHex: String

    init(_ palette: AidenPalette, increasedContrast: Bool) {
        labelHex = palette.foregroundHex
        trackHex = AidenSettingsTokens.trackHex(palette)
        if increasedContrast {
            let solid = palette.accentSolidFill
            // Some dark themes' solid accent is too close to the track; ink isn't.
            let accentShows = Color.contrastRatio(solid.fillHex, trackHex) >= 3
            thumbHex = accentShows ? solid.fillHex : palette.foregroundHex
            selectedLabelHex = accentShows ? solid.contentHex : palette.canvasHex
        } else {
            let isDark = Color.relativeLuminance(palette.canvasHex) < 0.5
            // In dark the raised surface is as light as the track, so the thumb lifts past it.
            thumbHex = isDark
                ? Color.mixHex(palette.raisedHex, palette.foregroundHex, fraction: 0.1)
                : palette.raisedHex
            selectedLabelHex = palette.foregroundHex
        }
    }
}

/// A quiet track with a raised thumb under the chosen option, for two to four
/// short choices (Daily / Weekly / Monthly). Each option is a 44pt button that
/// VoiceOver reads with the selected trait, and swiping up or down on any of
/// them moves the choice. At accessibility text sizes the options stack, so
/// no label is cut short.
struct AidenPillSegmentedControl<Value: Hashable>: View {
    @Binding var selection: Value
    let options: [Value]
    let accessibilityLabel: LocalizedStringKey
    let label: (Value) -> LocalizedStringKey

    @Environment(\.aidenPalette) private var palette
    @Environment(\.colorSchemeContrast) private var contrast
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?
    @Namespace private var thumb

    init(
        selection: Binding<Value>,
        options: [Value],
        accessibilityLabel: LocalizedStringKey,
        label: @escaping (Value) -> LocalizedStringKey
    ) {
        _selection = selection
        self.options = options
        self.accessibilityLabel = accessibilityLabel
        self.label = label
    }

    /// The option `offset` steps from `current`, held at the ends. An unknown
    /// current value starts from the first option.
    nonisolated static func step(from current: Value, by offset: Int, in options: [Value]) -> Value? {
        guard !options.isEmpty else { return nil }
        let index = options.firstIndex(of: current) ?? 0
        return options[min(max(index + offset, 0), options.count - 1)]
    }

    var body: some View {
        let layout = dynamicTypeSize.isAccessibilitySize
            ? AnyLayout(VStackLayout(spacing: 0))
            : AnyLayout(HStackLayout(spacing: 0))
        let colors = AidenSegmentColors(palette, increasedContrast: contrast == .increased)
        layout {
            ForEach(options, id: \.self) { option in
                segment(option, colors: colors)
            }
        }
        .background(
            Color(aidenHex: colors.trackHex),
            in: RoundedRectangle(cornerRadius: AidenSettingsTokens.minimumHitSize / 2, style: .continuous)
        )
        .aidenAnimation(.choose, value: selection)
        .accessibilityElement(children: .contain)
        .accessibilityLabel(accessibilityLabel)
    }

    private func segment(_ option: Value, colors: AidenSegmentColors) -> some View {
        let isSelected = option == selection
        return Button {
            guard !isSelected else { return }
            choose { selection = option }
        } label: {
            Text(label(option))
                .aidenType(.control)
                .fontWeight(isSelected ? .semibold : .regular)
                .foregroundStyle(Color(aidenHex: isSelected ? colors.selectedLabelHex : colors.labelHex))
                .multilineTextAlignment(.center)
                .frame(maxWidth: .infinity, minHeight: AidenSettingsTokens.minimumHitSize - 2 * AidenSpacing.xs)
                .padding(.horizontal, AidenSpacing.s)
                .background {
                    if isSelected {
                        Capsule()
                            .fill(Color(aidenHex: colors.thumbHex))
                            .matchedGeometryEffect(id: "thumb", in: thumb)
                    }
                }
                .padding(AidenSpacing.xs)
                .frame(minHeight: AidenSettingsTokens.minimumHitSize)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(isSelected ? .isSelected : [])
        .accessibilityAdjustableAction { direction in
            choose {
                switch direction {
                case .increment: move(by: 1)
                case .decrement: move(by: -1)
                @unknown default: break
                }
            }
        }
    }

    /// Plays the selection haptic only for a choice that took: a binding that
    /// asks first keeps the old one.
    private func choose(_ change: () -> Void) {
        if Self.took(change, in: _selection) { haptics?.play(.selection) }
    }

    static func took(_ change: () -> Void, in selection: Binding<Value>) -> Bool {
        let old = selection.wrappedValue
        change()
        return selection.wrappedValue != old
    }

    /// Moves the choice `offset` options along, as VoiceOver's swipe does.
    func move(by offset: Int) {
        if let next = Self.step(from: selection, by: offset, in: options), next != selection {
            selection = next
        }
    }
}

// MARK: - Swatches

/// A round colour choice. `ring` paints an inner dot (a theme's accent over
/// its canvas). The chosen swatch shows a check, never a border.
struct AidenSwatch: View {
    let fill: Color
    var ring: Color?
    let isSelected: Bool
    let label: LocalizedStringKey
    var size: CGFloat = 36
    @Environment(\.aidenPalette) private var palette

    var body: some View {
        ZStack {
            Circle().fill(fill)
            if let ring {
                Circle().fill(ring).padding(size * 0.28)
            }
            if isSelected {
                Image(systemName: "checkmark")
                    .font(.system(size: size * 0.38, weight: .bold))
                    .foregroundStyle(palette.foreground)
                    .padding(size * 0.14)
                    .background(palette.raised, in: Circle())
            }
        }
        .frame(width: size, height: size)
        .frame(minWidth: 44, minHeight: 44)
        .contentShape(Circle())
        .accessibilityElement()
        .accessibilityLabel(label)
        .accessibilityAddTraits(isSelected ? .isSelected : [])
    }
}

/// What a swatch grid draws for one item.
struct AidenSwatchStyle {
    let fill: Color
    var ring: Color?
    let label: LocalizedStringKey
}

/// Swatches in rows of `columns`; tapping one chooses it.
struct AidenSwatchGrid<Item: Identifiable>: View {
    var columns: Int = 5
    let items: [Item]
    @Binding var selection: Item.ID
    let style: (Item) -> AidenSwatchStyle

    var body: some View {
        LazyVGrid(
            columns: Array(repeating: GridItem(.flexible(), spacing: AidenSpacing.s), count: max(columns, 1)),
            spacing: AidenSpacing.s
        ) {
            ForEach(items) { item in
                let look = style(item)
                Button {
                    selection = item.id
                } label: {
                    AidenSwatch(fill: look.fill, ring: look.ring, isSelected: item.id == selection, label: look.label)
                }
                .buttonStyle(.plain)
            }
        }
    }
}

// MARK: - Stat hero

/// One large figure with its caption, and an optional mark beside it. Straight
/// on a page it takes `captionHPadding` round it, as a section caption does.
struct AidenStatHero<Accessory: View>: View {
    let value: String
    let caption: LocalizedStringKey
    /// The figure hasn't arrived: it draws as a redacted placeholder of the
    /// same size, so the page doesn't jump when it does.
    var isPlaceholder = false
    @ViewBuilder let accessory: () -> Accessory
    @Environment(\.aidenPalette) private var palette

    /// `value` is a figure and draws as it is; `caption` is looked up.
    init(value: String, caption: LocalizedStringKey, isPlaceholder: Bool = false, @ViewBuilder accessory: @escaping () -> Accessory) {
        self.value = value
        self.caption = caption
        self.isPlaceholder = isPlaceholder
        self.accessory = accessory
    }

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: AidenSpacing.s) {
            VStack(alignment: .leading, spacing: 2) {
                Text(verbatim: isPlaceholder ? "00,000" : value)
                    // Fixed-width digits would set a leading 1 in from the caption.
                    .aidenType(.statHero)
                    .foregroundStyle(palette.foreground)
                    .minimumScaleFactor(0.6)
                    .lineLimit(1)
                    .redacted(reason: isPlaceholder ? .placeholder : [])
                Text(caption)
                    .aidenType(.statCaption)
                    .foregroundStyle(palette.secondary)
            }
            Spacer(minLength: 0)
            accessory()
        }
        .accessibilityElement(children: .combine)
        .accessibilityValue(isPlaceholder ? Text("Loading") : Text(""))
    }
}

extension AidenStatHero where Accessory == EmptyView {
    init(value: String, caption: LocalizedStringKey, isPlaceholder: Bool = false) {
        self.init(value: value, caption: caption, isPlaceholder: isPlaceholder) { EmptyView() }
    }
}

// MARK: - Heatmap

/// Days as squares in rows of `columns`, a deeper accent for busier days and
/// a small dot for a day with nothing, with a Less/More legend. VoiceOver
/// reads it as one element: the caller's summary of the period. While its
/// days are on the way (`isPlaceholder`) every square is a softly pulsing
/// skeleton and the legend is hidden in place, so loading never reads as a
/// month with no activity and nothing moves when the days land.
struct AidenHeatmap<Day: Identifiable>: View {
    let days: [Day]
    var columns: Int = 10
    var isPlaceholder = false
    let value: (Day) -> Double
    let accessibilitySummary: LocalizedStringKey
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.aidenLowPowerMode) private var lowPowerMode
    @State private var dimmed = false

    /// How strongly a day is tinted, 0...1, or nil for a day with nothing.
    /// It grows with the square root, so a quiet day next to a busy one still shows.
    nonisolated static func intensity(_ value: Double, maximum: Double) -> Double? {
        guard value > 0, maximum > 0 else { return nil }
        return 0.22 + 0.78 * min(value / maximum, 1).squareRoot()
    }

    /// The share of a square an empty day's dot fills.
    static var emptyDotScale: CGFloat { 0.3 }

    var body: some View {
        let maximum = days.map(value).max() ?? 0
        VStack(alignment: .leading, spacing: AidenSpacing.s) {
            LazyVGrid(
                columns: Array(repeating: GridItem(.flexible(), spacing: AidenSpacing.xs), count: max(columns, 1)),
                spacing: AidenSpacing.xs
            ) {
                ForEach(days) { day in
                    Group {
                        if isPlaceholder {
                            RoundedRectangle(cornerRadius: 5, style: .continuous)
                                .fill(AidenSkeletonRow.fill(palette))
                        } else {
                            cell(Self.intensity(value(day), maximum: maximum), cornerRadius: 5)
                        }
                    }
                    .aspectRatio(1, contentMode: .fit)
                }
            }
            .opacity(isPlaceholder && dimmed ? 0.55 : 1)
            HStack(spacing: AidenSpacing.xs) {
                Text("Less")
                ForEach(0..<5, id: \.self) { level in
                    cell(level == 0 ? nil : Self.intensity(Double(level), maximum: 4), cornerRadius: 3)
                        .frame(width: 14, height: 14)
                }
                Text("More")
            }
            .aidenType(.statCaption)
            .foregroundStyle(palette.secondary)
            .opacity(isPlaceholder ? 0 : 1)
        }
        .task(id: isPlaceholder && !(reduceMotion || lowPowerMode)) {
            guard isPlaceholder, !(reduceMotion || lowPowerMode) else {
                dimmed = false
                return
            }
            withAnimation(.easeInOut(duration: 0.9).repeatForever(autoreverses: true)) { dimmed = true }
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(accessibilitySummary)
    }

    /// A tinted square, or for an empty day a secondary-ink dot, which holds
    /// 3:1 on the card where a faint square would vanish.
    @ViewBuilder
    private func cell(_ intensity: Double?, cornerRadius: CGFloat) -> some View {
        if let intensity {
            RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                .fill(palette.accent.opacity(intensity))
        } else {
            GeometryReader { proxy in
                let side = min(proxy.size.width, proxy.size.height) * Self.emptyDotScale
                Circle()
                    .fill(palette.secondary)
                    .frame(width: side, height: side)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
    }
}

// MARK: - Circle icon button

/// A round, solid-filled glyph button: compose, send, start. The glyph sits
/// on the palette's solid fill, and the hit area stays 44pt.
struct AidenCircleIconButton: View {
    let symbol: String
    let label: LocalizedStringKey
    var tone: AidenSolidFillTone = .accent
    var diameter: CGFloat = 36
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Image(systemName: symbol)
                .font(.system(size: diameter * 0.42, weight: .semibold))
                .frame(width: diameter, height: diameter)
        }
        .buttonStyle(AidenSolidFillButtonStyle(tone: tone, shape: Circle(), hitSize: max(diameter, 44)))
        .accessibilityLabel(label)
    }
}
