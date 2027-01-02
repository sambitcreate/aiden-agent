import SwiftUI

/// A row's state as data: the word and its tone ("Failed", danger).
struct AidenRowStatus: Equatable, Sendable {
    let text: String
    let tone: AidenStatusTone

    init(_ text: String, tone: AidenStatusTone) {
        self.text = text
        self.tone = tone
    }
}

/// A small fact about a row, drawn as a quiet symbol after its title.
enum AidenTextRowMark: Sendable, CaseIterable {
    case fork, pinned

    var symbol: String {
        switch self {
        case .fork: "arrow.triangle.branch"
        case .pinned: "pin.fill"
        }
    }

    var spoken: String {
        switch self {
        case .fork: String(localized: "Fork")
        case .pinned: String(localized: "Pinned")
        }
    }
}

/// The app's list row: words on the canvas, with no card, icon or separator.
/// A title, an optional line under it ("Failed · Morning brief") and a short
/// trailing time. `leading` is for a face (a Bot, a computer) and `trailing`
/// for what words can't show; both stay out of the spoken label.
///
/// It draws only. Put it in a `Button` with `AidenTextRowButtonStyle`, then
/// give that `aidenListRow(isSelected:)` in a `List`, or
/// `.padding(.horizontal, AidenSpacing.m)` in a stack, so its words start on
/// the 20pt page margin and its pressed fill stays off the screen's edges.
struct AidenTextRow<Leading: View, Trailing: View>: View {
    let title: String
    let status: AidenRowStatus?
    let detail: String?
    let time: String?
    let spokenTime: String?
    let marks: [AidenTextRowMark]
    let isUnread: Bool
    let isDimmed: Bool
    let leading: () -> Leading
    let trailing: () -> Trailing

    @Environment(\.aidenPalette) private var palette
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    /// `time` is what the row shows ("5m", from `AidenRowTime`) and
    /// `spokenTime` how VoiceOver says it; leave the second out where the first
    /// reads well. `isDimmed` is for a row whose computer is away: say so in
    /// `detail` too, because the quieter ink alone doesn't.
    init(
        title: String,
        status: AidenRowStatus? = nil,
        detail: String? = nil,
        time: String? = nil,
        spokenTime: String? = nil,
        marks: [AidenTextRowMark] = [],
        isUnread: Bool = false,
        isDimmed: Bool = false,
        @ViewBuilder leading: @escaping () -> Leading,
        @ViewBuilder trailing: @escaping () -> Trailing
    ) {
        self.title = title
        self.status = status
        self.detail = detail
        self.time = time
        self.spokenTime = spokenTime
        self.marks = marks
        self.isUnread = isUnread
        self.isDimmed = isDimmed
        self.leading = leading
        self.trailing = trailing
    }

    private var hasSecondLine: Bool { status != nil || detail != nil }

    var body: some View {
        let stacked = dynamicTypeSize.isAccessibilitySize
        let layout = stacked
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: AidenSpacing.xs))
            : AnyLayout(HStackLayout(spacing: AidenSpacing.m))
        HStack(spacing: AidenSpacing.m) {
            leading()
            layout {
                words(stacked: stacked)
                    .frame(maxWidth: .infinity, alignment: .leading)
                // An empty stack would still take its spacing from the title.
                if time != nil || Trailing.self != EmptyView.self {
                    HStack(spacing: AidenSpacing.s) {
                        if let time {
                            Text(verbatim: time)
                                .aidenType(.footnote)
                                .monospacedDigit()
                                .foregroundStyle(palette.secondary)
                                .lineLimit(1)
                                .fixedSize()
                        }
                        trailing()
                    }
                }
            }
        }
        .padding(.horizontal, AidenSpacing.s)
        .padding(.vertical, AidenSpacing.s)
        .frame(minHeight: hasSecondLine ? AidenSettingsTokens.twoLineRowMinHeight : AidenSettingsTokens.rowMinHeight)
        .contentShape(Rectangle())
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Text(verbatim: spokenLabel))
    }

    private func words(stacked: Bool) -> some View {
        VStack(alignment: .leading, spacing: stacked ? AidenSpacing.xs : 0) {
            HStack(alignment: .firstTextBaseline, spacing: AidenSpacing.xs) {
                Text(verbatim: title)
                    .aidenType(.rowTitle)
                    .fontWeight(isUnread ? .medium : .regular)
                    .foregroundStyle(isDimmed ? palette.secondary : palette.foreground)
                    .lineLimit(stacked ? 3 : 1)
                    .aidenValueTransition()
                    .aidenAnimation(.change, value: title)
                ForEach(marks, id: \.self) { mark in
                    Image(systemName: mark.symbol)
                        .aidenType(.footnote)
                        .foregroundStyle(palette.secondary)
                }
            }
            if let status {
                AidenStatusText("\(status.text)", tone: status.tone, detail: detail, isDimmed: isDimmed)
            } else if let detail {
                Text(verbatim: detail)
                    .aidenType(.footnote)
                    .foregroundStyle(palette.secondary)
                    .lineLimit(stacked ? nil : 1)
            }
        }
        .multilineTextAlignment(.leading)
    }

    /// "Fix the flaky test, Needs approval, Aiden Agent, 5 minutes ago,
    /// Pinned, Unread". The title comes first, so a list is quick to skim by
    /// ear and Voice Control answers to it.
    var spokenLabel: String {
        ([title, status?.text, detail?.replacingOccurrences(of: " · ", with: ", "), spokenTime ?? time]
            + marks.map(\.spoken)
            + [isUnread ? String(localized: "Unread") : nil])
            .compactMap { $0 }
            .filter { !$0.isEmpty }
            .joined(separator: ", ")
    }
}

extension AidenTextRow where Leading == EmptyView {
    init(
        title: String,
        status: AidenRowStatus? = nil,
        detail: String? = nil,
        time: String? = nil,
        spokenTime: String? = nil,
        marks: [AidenTextRowMark] = [],
        isUnread: Bool = false,
        isDimmed: Bool = false,
        @ViewBuilder trailing: @escaping () -> Trailing
    ) {
        self.init(
            title: title, status: status, detail: detail, time: time, spokenTime: spokenTime, marks: marks,
            isUnread: isUnread, isDimmed: isDimmed, leading: { EmptyView() }, trailing: trailing
        )
    }
}

extension AidenTextRow where Trailing == EmptyView {
    init(
        title: String,
        status: AidenRowStatus? = nil,
        detail: String? = nil,
        time: String? = nil,
        spokenTime: String? = nil,
        marks: [AidenTextRowMark] = [],
        isUnread: Bool = false,
        isDimmed: Bool = false,
        @ViewBuilder leading: @escaping () -> Leading
    ) {
        self.init(
            title: title, status: status, detail: detail, time: time, spokenTime: spokenTime, marks: marks,
            isUnread: isUnread, isDimmed: isDimmed, leading: leading, trailing: { EmptyView() }
        )
    }
}

extension AidenTextRow where Leading == EmptyView, Trailing == EmptyView {
    init(
        title: String,
        status: AidenRowStatus? = nil,
        detail: String? = nil,
        time: String? = nil,
        spokenTime: String? = nil,
        marks: [AidenTextRowMark] = [],
        isUnread: Bool = false,
        isDimmed: Bool = false
    ) {
        self.init(
            title: title, status: status, detail: detail, time: time, spokenTime: spokenTime, marks: marks,
            isUnread: isUnread, isDimmed: isDimmed, leading: { EmptyView() }, trailing: { EmptyView() }
        )
    }
}

/// A canvas row under the finger: a soft rounded fill, and nothing moves.
struct AidenTextRowButtonStyle: ButtonStyle {
    @Environment(\.aidenPalette) private var palette

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .background(
                palette.softFill.opacity(configuration.isPressed ? 1 : 0),
                in: RoundedRectangle(cornerRadius: AidenRadius.control, style: .continuous)
            )
    }
}

/// The chevron right after a quiet line's or a heading's words. It points down
/// while what the line opened is showing under it.
struct AidenDisclosureMark: View {
    var isExpanded = false

    var body: some View {
        Image(systemName: "chevron.right")
            .aidenType(.footnote)
            .fontWeight(.semibold)
            .imageScale(.small)
            .rotationEffect(.degrees(isExpanded ? 90 : 0))
            .aidenAnimation(.choose, value: isExpanded)
            .accessibilityHidden(true)
    }
}

/// One quiet line that opens or expands something ("Worked for 3m, 6 steps").
/// `isExpanded` nil means it opens a page or a sheet. With no action it is only
/// words. A new text fades in where the old one was.
struct AidenQuietLine: View {
    let text: String
    let detail: String?
    let detailTone: AidenStatusTone
    let isExpanded: Bool?
    let action: (() -> Void)?

    @Environment(\.aidenPalette) private var palette

    init(
        _ text: String,
        detail: String? = nil,
        detailTone: AidenStatusTone = .neutral,
        isExpanded: Bool? = nil,
        action: (() -> Void)? = nil
    ) {
        self.text = text
        self.detail = detail
        self.detailTone = detailTone
        self.isExpanded = isExpanded
        self.action = action
    }

    var body: some View {
        if let action {
            Button(action: action) {
                line.contentShape(Rectangle())
            }
            .buttonStyle(AidenPressStyle(scale: 1))
            .accessibilityElement(children: .combine)
            .accessibilityValue(expansion)
        } else {
            line
        }
    }

    private var line: some View {
        HStack(spacing: AidenSpacing.xs) {
            words
                .aidenType(.control)
                .multilineTextAlignment(.leading)
                .contentTransition(.opacity)
                .aidenAnimation(.change, value: text)
            if action != nil { AidenDisclosureMark(isExpanded: isExpanded == true) }
        }
        .foregroundStyle(palette.secondary)
        .frame(maxWidth: .infinity, minHeight: AidenSettingsTokens.minimumHitSize, alignment: .leading)
    }

    private var words: Text {
        guard let detail else { return Text(verbatim: text) }
        let toned = Text(verbatim: detail).foregroundStyle(Color(aidenHex: detailTone.textHex(palette)))
        return Text("\(Text(verbatim: text)) · \(toned)")
    }

    private var expansion: Text {
        switch isExpanded {
        case true?: Text("Expanded")
        case false?: Text("Collapsed")
        case nil: Text("")
        }
    }
}

/// An empty or unavailable page in words: what is so, why, and what to do about
/// it. The page places it; it draws no symbol.
struct AidenPlainNotice<Actions: View>: View {
    let title: LocalizedStringKey
    let message: String?
    let actions: () -> Actions
    @Environment(\.aidenPalette) private var palette

    init(_ title: LocalizedStringKey, message: String? = nil, @ViewBuilder actions: @escaping () -> Actions) {
        self.title = title
        self.message = message
        self.actions = actions
    }

    var body: some View {
        VStack(spacing: AidenSpacing.xl) {
            VStack(spacing: AidenSpacing.s) {
                Text(title)
                    .aidenType(.rowTitle)
                    .fontWeight(.semibold)
                    .foregroundStyle(palette.foreground)
                    .accessibilityAddTraits(.isHeader)
                if let message {
                    Text(verbatim: message)
                        .aidenType(.control)
                        .foregroundStyle(palette.secondary)
                }
            }
            actions()
        }
        .multilineTextAlignment(.center)
        .padding(.horizontal, AidenSpacing.xxxl)
        .frame(maxWidth: .infinity)
    }
}

extension AidenPlainNotice where Actions == EmptyView {
    init(_ title: LocalizedStringKey, message: String? = nil) {
        self.init(title, message: message) { EmptyView() }
    }
}
