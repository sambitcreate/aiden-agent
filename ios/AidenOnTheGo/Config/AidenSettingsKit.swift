import SwiftUI

// The grouped-page kit: the iOS counterpart of the web's `SettingsPage`,
// `FieldSet` and `Field` and Android's `AidenSettings*` composables
// (docs/settings-design-system.md). Pages are a title in the bar over borderless
// raised cards; rows put their control at the trailing edge; status is
// a coloured word.
//
// Every piece of text the kit draws is a `LocalizedStringKey`: a literal is
// looked up in the strings table, and a runtime value goes in as `"\(value)"`,
// which draws as it is.

extension View {
    /// Sets a step of the grouped-page type scale, at the phone's text size
    /// and the in-app Text size and font.
    func aidenType(_ step: AidenTypeScale) -> some View {
        modifier(AidenTypeModifier(step: step))
    }

    /// Where the separator under this row of an `AidenGroupedCard` starts.
    /// Kit rows set their own; anything else gets the text-row inset.
    func aidenSeparatorInset(_ inset: CGFloat) -> some View {
        containerValue(\.aidenSeparatorInset, inset)
    }

    /// Starts the separator under this row at its title, as the kit's own rows
    /// do: past the icon column when it has one. A row inside a link, a menu or
    /// a stack sets the inset on itself, which the card can't see, so its
    /// wrapper sets it again with this.
    func aidenSeparatorInset(hasIcon: Bool) -> some View {
        modifier(AidenRowSeparatorInset(hasIcon: hasIcon))
    }
}

private struct AidenRowSeparatorInset: ViewModifier {
    let hasIcon: Bool
    @Environment(\.aidenUIFontSize) private var uiFontSize
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @ScaledMetric(relativeTo: .body) private var iconPercent: CGFloat = 100

    func body(content: Content) -> some View {
        let column = AidenSettingsTokens.iconColumnWidth(uiFontSize: uiFontSize, percent: iconPercent)
        let drawsIcon = hasIcon && AidenSettingsTokens.showsRowIcon(at: dynamicTypeSize)
        content.aidenSeparatorInset(AidenSettingsTokens.separatorInset(iconColumn: drawsIcon ? column : nil))
    }
}

extension ContainerValues {
    @Entry var aidenSeparatorInset: CGFloat = AidenSettingsTokens.textRowSeparatorInset
}

private struct AidenTypeModifier: ViewModifier {
    let step: AidenTypeScale
    @Environment(\.aidenUIFont) private var uiFont
    @Environment(\.aidenUIFontSize) private var uiFontSize
    /// The phone's text size against the default, in percent, for this step's style.
    @ScaledMetric private var percent: CGFloat

    init(step: AidenTypeScale) {
        self.step = step
        _percent = ScaledMetric(wrappedValue: 100, relativeTo: step.textStyle)
    }

    func body(content: Content) -> some View {
        // At the default 17pt scale, every step except `pageTitle` matches its
        // native Dynamic Type text style point-for-point; returning the native
        // text style preserves UIFontDescriptor text-style metadata for
        // Dynamic Type updates and accessibility audits.
        if uiFontSize == AidenSettingsTokens.defaultUIFontSize,
           uiFont != .humanist,
           step != .pageTitle {
            let design: Font.Design = uiFont == .rounded ? .rounded : .default
            content.font(.system(step.textStyle, design: design).weight(step.weight))
        } else {
            let size = step.pointSize(uiFontSize: uiFontSize) * percent / 100
            content.font(uiFont.font(size: size).weight(step.weight))
        }
    }
}

// MARK: - Page

/// A grouped page: a compact title in the bar, an optional line under it, and
/// its sections stacked on the page background. The title is the navigation
/// bar's own (HIG), so it follows Dynamic Type but not the in-app Text size.
/// In a wide detail pane the column stops at a readable width.
struct AidenLargeTitlePage<Content: View>: View {
    let title: LocalizedStringKey
    var subtitle: LocalizedStringKey?
    var titleDisplayMode: NavigationBarItem.TitleDisplayMode = .inline
    @ViewBuilder let content: () -> Content
    @Environment(\.aidenPalette) private var palette

    init(
        _ title: LocalizedStringKey,
        subtitle: LocalizedStringKey? = nil,
        titleDisplayMode: NavigationBarItem.TitleDisplayMode = .inline,
        @ViewBuilder content: @escaping () -> Content
    ) {
        self.title = title
        self.subtitle = subtitle
        self.titleDisplayMode = titleDisplayMode
        self.content = content
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: AidenSpacing.xxl) {
                if let subtitle {
                    Text(subtitle)
                        .aidenType(.footnote)
                        .foregroundStyle(palette.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                        .padding(.horizontal, AidenSettingsTokens.captionHPadding)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
                content()
            }
            .padding(.horizontal, AidenSpacing.l)
            .padding(.vertical, AidenSpacing.m)
            .frame(maxWidth: AidenSettingsTokens.readableWidth)
            .frame(maxWidth: .infinity)
        }
        .scrollContentBackground(.hidden)
        .background(AidenSettingsTokens.pageBackground(palette).ignoresSafeArea())
        .navigationTitle(title)
        .navigationBarTitleDisplayMode(titleDisplayMode)
    }
}

/// A section of a grouped page: its caption, its card and the card's
/// footnote, held close together. The page spaces sections apart.
struct AidenSettingsSection<Content: View, Trailing: View>: View {
    var caption: LocalizedStringKey?
    var footer: LocalizedStringKey?
    @ViewBuilder let content: () -> Content
    @ViewBuilder let trailing: () -> Trailing

    init(
        _ caption: LocalizedStringKey? = nil,
        footer: LocalizedStringKey? = nil,
        @ViewBuilder content: @escaping () -> Content,
        @ViewBuilder trailing: @escaping () -> Trailing
    ) {
        self.caption = caption
        self.footer = footer
        self.content = content
        self.trailing = trailing
    }

    var body: some View {
        VStack(alignment: .leading, spacing: AidenSpacing.s) {
            if let caption {
                AidenSectionCaption(caption, trailing: trailing)
            }
            AidenGroupedCard(footer: footer, content: content)
        }
    }
}

extension AidenSettingsSection where Trailing == EmptyView {
    init(_ caption: LocalizedStringKey? = nil, footer: LocalizedStringKey? = nil, @ViewBuilder content: @escaping () -> Content) {
        self.init(caption, footer: footer, content: content) { EmptyView() }
    }
}

/// The secondary heading above a card, with an optional control at its end.
/// It sits on the page margin, as the headings of a list with no cards do.
struct AidenSectionCaption<Trailing: View>: View {
    let title: LocalizedStringKey
    @ViewBuilder let trailing: () -> Trailing
    @Environment(\.aidenPalette) private var palette

    init(_ title: LocalizedStringKey, @ViewBuilder trailing: @escaping () -> Trailing) {
        self.title = title
        self.trailing = trailing
    }

    var body: some View {
        HStack(alignment: .firstTextBaseline) {
            Text(title)
                .aidenType(.sectionCaption)
                .foregroundStyle(palette.secondary)
                .accessibilityAddTraits(.isHeader)
            Spacer(minLength: AidenSpacing.s)
            trailing()
        }
        .padding(.horizontal, AidenSettingsTokens.captionHPadding)
    }
}

extension AidenSectionCaption where Trailing == EmptyView {
    init(_ title: LocalizedStringKey) {
        self.init(title) { EmptyView() }
    }
}

// MARK: - Card

/// A borderless raised card that draws an inset separator under each row but
/// the last, starting where that row asks (`aidenSeparatorInset`) and ending
/// at the row's padding, and an optional footnote under it.
struct AidenGroupedCard<Content: View>: View {
    var footer: LocalizedStringKey?
    @ViewBuilder let content: () -> Content
    @Environment(\.aidenPalette) private var palette
    @Environment(\.displayScale) private var displayScale

    init(footer: LocalizedStringKey? = nil, @ViewBuilder content: @escaping () -> Content) {
        self.footer = footer
        self.content = content
    }

    var body: some View {
        VStack(alignment: .leading, spacing: AidenSpacing.s) {
            Group(subviews: content()) { rows in
                VStack(spacing: 0) {
                    ForEach(rows) { row in
                        row
                        if row.id != rows.last?.id {
                            Rectangle()
                                .fill(AidenSettingsTokens.separator(palette))
                                .frame(height: 1 / displayScale)
                                .padding(.leading, row.containerValues.aidenSeparatorInset)
                                .padding(.trailing, AidenSettingsTokens.rowHPadding)
                                .accessibilityHidden(true)
                        }
                    }
                }
                .background(AidenSettingsTokens.cardFill(palette))
                .clipShape(RoundedRectangle(cornerRadius: AidenSettingsTokens.cardRadius, style: .continuous))
            }
            if let footer {
                Text(footer)
                    .aidenType(.footnote)
                    .foregroundStyle(palette.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.horizontal, AidenSettingsTokens.captionHPadding)
            }
        }
    }
}

// MARK: - Rows

/// What a row shows at its trailing edge. A row with its own trailing view
/// passes it to `AidenSettingsRow(…) { … }` instead.
enum AidenSettingsAccessory {
    case none
    case value(LocalizedStringKey)
    case chevron
    case valueChevron(LocalizedStringKey)
    /// The row opens a menu of choices, and says which one holds.
    case valueMenu(LocalizedStringKey)
    /// The row opens a menu, with what it holds already said elsewhere on it.
    case menu
    /// A switch; the whole row flips it, and the row's `action` is not used.
    case toggle(Binding<Bool>)
    /// A switch whose state isn't known yet (its host hasn't answered): a
    /// spinner in its place, and nothing to flip.
    case loadingToggle
    /// A status in words, in its tone's colour.
    case status(LocalizedStringKey, tone: AidenStatusTone)

    /// The symbol at the row's end that says what a tap does.
    var disclosureSymbol: String? {
        switch self {
        case .chevron, .valueChevron: "chevron.right"
        case .menu, .valueMenu: "chevron.up.chevron.down"
        case .none, .value, .toggle, .loadingToggle, .status: nil
        }
    }
}

extension AidenSettingsTokens {
    /// The icon column at a text size: 28pt by default, growing with the
    /// symbol so a large glyph never runs into its title.
    static func iconColumnWidth(uiFontSize: Int, percent: CGFloat) -> CGFloat {
        let scaled = iconColumnWidth * CGFloat(uiFontSize) / CGFloat(defaultUIFontSize) * percent / 100
        return max(iconColumnWidth, scaled.rounded(.up))
    }

    /// At accessibility sizes a row drops its symbol, which only repeats the
    /// title, so the title gets the width and doesn't break inside a word.
    static func showsRowIcon(at size: DynamicTypeSize) -> Bool { !size.isAccessibilitySize }

    /// Where the separator under a row starts: at its title.
    static func separatorInset(iconColumn: CGFloat?) -> CGFloat {
        guard let iconColumn else { return textRowSeparatorInset }
        return rowHPadding + iconColumn + AidenSpacing.m
    }
}

/// A settings row: a plain leading symbol (never on a tile), a title, an
/// optional line under it, and its control at the end. With an action it is
/// a button, so it keeps the keyboard focus ring; a toggle row flips its
/// switch from anywhere on the row. A disabled reason dims the row and says
/// why under the title. A trailing view must not be a control of its own in
/// a row with an action: the whole row is already the button.
struct AidenSettingsRow<Trailing: View>: View {
    var icon: String?
    let title: LocalizedStringKey
    var subtitle: LocalizedStringKey?
    var accessory: AidenSettingsAccessory
    var disabledReason: LocalizedStringKey?
    var action: (() -> Void)?
    @ViewBuilder let trailing: () -> Trailing

    init(
        icon: String? = nil,
        title: LocalizedStringKey,
        subtitle: LocalizedStringKey? = nil,
        accessory: AidenSettingsAccessory = .none,
        disabledReason: LocalizedStringKey? = nil,
        action: (() -> Void)? = nil,
        @ViewBuilder trailing: @escaping () -> Trailing
    ) {
        self.icon = icon
        self.title = title
        self.subtitle = subtitle
        self.accessory = accessory
        self.disabledReason = disabledReason
        self.action = action
        self.trailing = trailing
    }

    var body: some View {
        AidenSettingsRowShell(
            title: title,
            subtitle: subtitle,
            accessory: accessory,
            disabledReason: disabledReason,
            action: action,
            leading: { if let icon { AidenSettingsRowIcon(symbol: icon) } },
            trailing: trailing
        )
        .aidenSeparatorInset(hasIcon: icon != nil)
    }
}

extension AidenSettingsRow where Trailing == EmptyView {
    init(
        icon: String? = nil,
        title: LocalizedStringKey,
        subtitle: LocalizedStringKey? = nil,
        accessory: AidenSettingsAccessory = .none,
        disabledReason: LocalizedStringKey? = nil,
        action: (() -> Void)? = nil
    ) {
        self.init(
            icon: icon, title: title, subtitle: subtitle, accessory: accessory,
            disabledReason: disabledReason, action: action
        ) { EmptyView() }
    }
}

/// A row that opens a page on the current stack.
struct AidenNavigationRow: View {
    let route: AidenAppRoute
    var icon: String?
    let title: LocalizedStringKey
    var subtitle: LocalizedStringKey?
    var value: LocalizedStringKey?

    var body: some View {
        NavigationLink(value: route) {
            AidenSettingsRowLabel(
                title: title,
                subtitle: subtitle,
                accessory: value.map { .valueChevron($0) } ?? .chevron,
                disabledReason: nil,
                leading: { if let icon { AidenSettingsRowIcon(symbol: icon) } },
                trailing: { EmptyView() }
            )
        }
        .buttonStyle(AidenSettingsRowButtonStyle())
        .aidenSeparatorInset(hasIcon: icon != nil)
    }
}

/// A row led by a Bot's avatar: a per-Bot usage line, a Bot picker's value.
struct AidenAvatarValueRow: View {
    let avatar: AidenBotSemanticAvatar
    let name: String
    var subtitle: LocalizedStringKey?
    var value: LocalizedStringKey?
    var action: (() -> Void)?

    var body: some View {
        AidenSettingsRowShell(
            title: "\(name)",
            subtitle: subtitle,
            accessory: value.map { action == nil ? .value($0) : .valueChevron($0) } ?? (action == nil ? .none : .chevron),
            disabledReason: nil,
            action: action,
            leading: {
                AidenBotSemanticAvatarView(avatar: avatar, name: name, size: 28)
                    .frame(width: AidenSettingsTokens.iconColumnWidth)
            },
            trailing: { EmptyView() }
        )
        .aidenSeparatorInset(AidenSettingsTokens.separatorLeadingInset)
    }
}

private struct AidenSettingsRowIcon: View {
    let symbol: String
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenUIFontSize) private var uiFontSize
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @ScaledMetric(relativeTo: .body) private var percent: CGFloat = 100

    var body: some View {
        if AidenSettingsTokens.showsRowIcon(at: dynamicTypeSize) {
            Image(systemName: symbol)
                .aidenType(.rowTitle)
                .foregroundStyle(palette.secondary)
                .frame(width: AidenSettingsTokens.iconColumnWidth(uiFontSize: uiFontSize, percent: percent))
                .accessibilityHidden(true)
        }
    }
}

/// Wraps a row's label in what makes it interactive: a switch, a button or nothing.
private struct AidenSettingsRowShell<Leading: View, Trailing: View>: View {
    let title: LocalizedStringKey
    let subtitle: LocalizedStringKey?
    let accessory: AidenSettingsAccessory
    let disabledReason: LocalizedStringKey?
    let action: (() -> Void)?
    @ViewBuilder let leading: () -> Leading
    @ViewBuilder let trailing: () -> Trailing

    var body: some View {
        Group {
            if case .toggle(let isOn) = accessory {
                Toggle(isOn: isOn) { label(showsControl: false) }
                    .toggleStyle(AidenSettingsRowToggleStyle())
            } else if case .loadingToggle = accessory {
                label(showsControl: true)
                    .accessibilityElement(children: .combine)
                    .accessibilityAddTraits(.isToggle)
                    .accessibilityValue(Text("Loading"))
            } else if let action {
                Button(action: action) { label(showsControl: true) }
                    .buttonStyle(AidenSettingsRowButtonStyle())
            } else {
                label(showsControl: true)
                    .accessibilityElement(children: .combine)
            }
        }
        .disabled(disabledReason != nil)
    }

    private func label(showsControl: Bool) -> AidenSettingsRowLabel<Leading, Trailing> {
        AidenSettingsRowLabel(
            title: title,
            subtitle: subtitle,
            accessory: showsControl ? accessory : .none,
            disabledReason: disabledReason,
            leading: leading,
            trailing: trailing
        )
    }
}

/// A row's layout: leading mark, text, trailing control. At accessibility
/// text sizes, or when a plain title and its value don't fit on one line, the
/// value moves under the title and wraps instead of truncating; the chevron
/// stays at the end, centred on the row.
private struct AidenSettingsRowLabel<Leading: View, Trailing: View>: View {
    let title: LocalizedStringKey
    let subtitle: LocalizedStringKey?
    let accessory: AidenSettingsAccessory
    let disabledReason: LocalizedStringKey?
    @ViewBuilder let leading: () -> Leading
    @ViewBuilder let trailing: () -> Trailing
    @Environment(\.aidenPalette) private var palette
    @Environment(\.isEnabled) private var isEnabled
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    /// Only a title on its own: a subtitle's ideal width is its whole
    /// sentence, which would stack rows that have room.
    private var stacksWhenTight: Bool {
        guard subtitle == nil, disabledReason == nil else { return false }
        return switch accessory {
        case .value, .valueChevron, .valueMenu, .status: true
        case .none, .chevron, .menu, .toggle, .loadingToggle: false
        }
    }

    var body: some View {
        let stacked = dynamicTypeSize.isAccessibilitySize
        let content = stacked
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: AidenSpacing.xs))
            : stacksWhenTight
                ? AnyLayout(AidenTitleValueLayout())
                : AnyLayout(HStackLayout(spacing: AidenSpacing.m))
        HStack(spacing: AidenSpacing.m) {
            leading()
            content {
                // The title is offered its width first; the value takes what
                // is left and truncates, or wraps under it when stacked.
                text
                    .frame(maxWidth: stacked ? .infinity : nil, alignment: .leading)
                    .layoutPriority(1)
                if !stacked, !stacksWhenTight {
                    Spacer(minLength: 0)
                }
                control(stacked: stacked || stacksWhenTight)
                trailing()
            }
            if let symbol = accessory.disclosureSymbol {
                disclosure(symbol)
            }
        }
        .padding(.horizontal, AidenSettingsTokens.rowHPadding)
        .padding(.vertical, AidenSettingsTokens.rowVPadding)
        .frame(minHeight: AidenSettingsTokens.rowMinHeight)
        .contentShape(Rectangle())
    }

    /// Title, subtitle and reason. Disabled, the title steps back to the quieter ink.
    private var text: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(title)
                .aidenType(.rowTitle)
                .foregroundStyle(isEnabled ? palette.foreground : palette.secondary)
                .fixedSize(horizontal: false, vertical: true)
            if let subtitle {
                Text(subtitle)
                    .aidenType(.footnote)
                    .foregroundStyle(palette.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if let disabledReason {
                Text(disabledReason)
                    .aidenType(.footnote)
                    .foregroundStyle(palette.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
    }

    @ViewBuilder
    private func control(stacked: Bool) -> some View {
        switch accessory {
        case .none, .chevron, .menu, .toggle:
            EmptyView()
        case .loadingToggle:
            ProgressView()
                .controlSize(.small)
                .accessibilityHidden(true)
        case .value(let value), .valueChevron(let value), .valueMenu(let value):
            Text(value)
                .aidenType(.rowValue)
                .foregroundStyle(palette.secondary)
                .lineLimit(stacked ? nil : 1)
                .multilineTextAlignment(stacked ? .leading : .trailing)
                .fixedSize(horizontal: false, vertical: stacked)
        case .status(let text, let tone):
            AidenStatusText(text, tone: tone, step: .rowValue)
        }
    }

    private func disclosure(_ symbol: String) -> some View {
        Image(systemName: symbol)
            .aidenType(.footnote)
            .fontWeight(.semibold)
            .foregroundStyle(AidenSettingsTokens.chevron(palette))
            .accessibilityHidden(true)
    }
}

/// A title at the leading edge and its value at the trailing one, or the value
/// under the title when the two don't fit side by side. One layout rather than
/// `ViewThatFits`, so the same text views stay put as the text size changes.
private struct AidenTitleValueLayout: Layout {
    private func fits(_ subviews: Subviews, in width: CGFloat?) -> Bool {
        guard let width else { return true }
        let ideal = subviews.map { $0.sizeThatFits(.unspecified).width }.reduce(0, +)
        return ideal + AidenSpacing.m * CGFloat(max(subviews.count - 1, 0)) <= width
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        if fits(subviews, in: proposal.width) {
            let sizes = subviews.map { $0.sizeThatFits(.unspecified) }
            let ideal = sizes.map(\.width).reduce(0, +) + AidenSpacing.m * CGFloat(max(sizes.count - 1, 0))
            let width = proposal.width.map { $0.isFinite ? $0 : ideal } ?? ideal
            return CGSize(width: width, height: sizes.map(\.height).max() ?? 0)
        }
        let sizes = subviews.map { $0.sizeThatFits(ProposedViewSize(width: proposal.width, height: nil)) }
        return CGSize(
            width: proposal.width ?? 0,
            height: sizes.map(\.height).reduce(0, +) + AidenSpacing.xs * CGFloat(max(sizes.count - 1, 0))
        )
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        if fits(subviews, in: bounds.width) {
            var trailing = bounds.maxX
            for index in subviews.indices.reversed() where index > subviews.startIndex {
                subviews[index].place(at: CGPoint(x: trailing, y: bounds.midY), anchor: .trailing, proposal: .unspecified)
                trailing -= subviews[index].sizeThatFits(.unspecified).width + AidenSpacing.m
            }
            subviews.first?.place(at: CGPoint(x: bounds.minX, y: bounds.midY), anchor: .leading, proposal: .unspecified)
            return
        }
        let line = ProposedViewSize(width: bounds.width, height: nil)
        var y = bounds.minY
        for subview in subviews {
            subview.place(at: CGPoint(x: bounds.minX, y: y), anchor: .topLeading, proposal: line)
            y += subview.sizeThatFits(line).height + AidenSpacing.xs
        }
    }
}

/// A row's press: the card dims under the finger. Focus stays the system's.
struct AidenSettingsRowButtonStyle: ButtonStyle {
    @Environment(\.aidenPalette) private var palette

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .background(configuration.isPressed ? AidenSettingsTokens.pressedFill(palette) : .clear)
    }
}

/// A toggle row: the label on the left, the palette's switch on the right.
/// The row is one button, so a tap on the label flips the switch and the row
/// keeps the keyboard focus ring. The switch takes its own taps too, so a
/// tap on the knob flips it once (the row's Button never sees it); it stays
/// hidden from VoiceOver, which flips the row.
private struct AidenSettingsRowToggleStyle: ToggleStyle {
    @Environment(\.aidenPalette) private var palette

    func makeBody(configuration: Configuration) -> some View {
        Button {
            configuration.isOn.toggle()
        } label: {
            HStack(spacing: 0) {
                configuration.label
                Toggle("", isOn: configuration.$isOn)
                    .labelsHidden()
                    .toggleStyle(AidenSwitchToggleStyle(onTrack: Color(aidenHex: palette.switchOnTrackHex)))
                    // The switch takes its own touches: the row's label is
                    // the Button's only hit area, so a tap on the knob, where
                    // people aim, would otherwise fall through the row.
                    .padding(.trailing, AidenSettingsTokens.rowHPadding)
                    .accessibilityHidden(true)
            }
        }
        .buttonStyle(AidenSettingsRowButtonStyle())
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(.isToggle)
        .accessibilityValue(configuration.isOn ? Text("On") : Text("Off"))
    }
}
